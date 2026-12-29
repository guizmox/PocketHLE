//! Controller navigation for launcher widgets. Guest input never uses this path.
use eframe::egui::{self, Event, Id, Key, Modifiers, Response, Ui, WidgetText};
use std::{
    collections::HashMap,
    hash::Hash,
    time::{Duration, Instant},
};

fn state_id() -> Id {
    Id::new("launcher_controller_widgets")
}
#[derive(Clone, Default)]
struct Widgets {
    text: HashMap<Id, String>,
    committed: HashMap<Id, String>,
    popup: Option<Popup>,
    collecting: Option<Vec<(Id, bool)>>,
    page: Option<Id>,
    page_items: Vec<Id>,
    sliders: Vec<Id>,
    grid: Option<GridFocus>,
    page_collecting: bool,
    page_seen: bool,
    toolbar_items: Vec<Id>,
    toolbar_collecting: bool,
    toolbar_seen: bool,
    last_page: Option<Id>,
    reveal_focus: Option<Id>,
    modal_input: bool,
    navigation_focus: bool,
}
impl Widgets {
    fn page_target(&self) -> Option<Id> {
        self.last_page
            .filter(|id| self.page_items.contains(id))
            .or_else(|| self.page_items.first().copied())
    }
}

/// Row-major cells followed by the optional action below the grid.
#[derive(Clone, Copy)]
struct GridFocus {
    columns: usize,
    cells: usize,
    last_cell: usize,
}

impl GridFocus {
    fn step(self, current: usize, count: usize, control: &str) -> usize {
        if current >= self.cells {
            return match control {
                "DPadUp" | "LeftStickUp" => self.last_cell,
                _ => current,
            };
        }
        if matches!(control, "DPadDown" | "LeftStickDown")
            && current + self.columns >= self.cells
            && count > self.cells
        {
            return self.cells;
        }
        crate::deck_navigation::next_index(current, self.cells, self.columns, control)
            .unwrap_or(current)
    }
}

#[derive(Clone)]
struct Popup {
    owner: Id,
    items: Vec<Id>,
}
// Mouse focus is descriptive: it must not scroll a distant navigation owner
// back into view. Only keyboard/controller navigation requests automatic reveal.
fn reveal_gained_focus(ui: &Ui, response: &Response) -> bool {
    response.gained_focus()
        && (widgets(ui.ctx()).navigation_focus || widgets(ui.ctx()).collecting.is_some())
}
fn widgets(ctx: &egui::Context) -> Widgets {
    ctx.data_mut(|d| d.get_temp::<Widgets>(state_id()).unwrap_or_default())
}
fn edit_widgets(ctx: &egui::Context, edit: impl FnOnce(&mut Widgets)) {
    ctx.data_mut(|d| edit(d.get_temp_mut_or_default::<Widgets>(state_id())));
}

fn request_focus(ctx: &egui::Context, target: Id) {
    ctx.memory_mut(|m| m.request_focus(target));
    edit_widgets(ctx, |w| w.reveal_focus = Some(target));
}

#[derive(Default)]
pub struct Navigation {
    pending: Vec<String>,
    held: Option<(String, Instant)>,
    keyboard: Option<Keyboard>,
    used: bool,
}
#[derive(Clone, Copy)]
struct KeyboardLayout {
    key: egui::Vec2,
    gap: f32,
    font_size: f32,
}
impl KeyboardLayout {
    fn for_viewport(size: egui::Vec2) -> Self {
        let width = (size.x - 48.0).max(100.0);
        let gap = if width >= 600.0 { 6.0 } else { 4.0 };
        let key_width = ((width - 9.0 * gap) / 10.0).clamp(6.0, 64.0);
        let key_height = ((size.y - 152.0 - 4.0 * gap) / 5.0).clamp(16.0, 40.0);
        Self {
            key: egui::vec2(key_width, key_height),
            gap,
            font_size: (key_height * 0.44).min(18.0).min(key_width * 0.48),
        }
    }
    fn width(self) -> f32 {
        self.key.x * 10.0 + self.gap * 9.0
    }
}

struct Keyboard {
    field: Id,
    value: String,
    index: usize,
    upper: bool,
    symbols: bool,
}
impl Navigation {
    pub fn stop_repeat(&mut self) {
        self.pending.clear();
        self.held = None;
    }
    pub fn press(&mut self, control: &str) {
        self.used = true;
        self.pending.push(control.into());
        if crate::deck_navigation::is_direction(control) {
            self.held = Some((control.into(), Instant::now() + Duration::from_millis(350)));
        }
    }
    pub fn release(&mut self, control: &str) {
        if self.held.as_ref().is_some_and(|(c, _)| c == control) {
            self.held = None;
        }
    }
    pub fn keyboard_open(&self) -> bool {
        self.keyboard.is_some()
    }
    pub fn back(&mut self, ctx: &egui::Context) -> bool {
        self.held = None;
        self.pending.clear();
        if self.keyboard.take().is_some() {
            return true;
        }
        if ctx.memory(|m| m.any_popup_open()) {
            let owner = widgets(ctx).popup.map(|p| p.owner);
            ctx.memory_mut(|m| {
                m.close_popup();
                if let Some(owner) = owner {
                    m.request_focus(owner);
                }
            });
            edit_widgets(ctx, |w| w.popup = None);
            return true;
        }
        let state = widgets(ctx);
        if toolbar_focused(ctx) {
            if let Some(target) = state.page_target() {
                request_focus(ctx, target);
            } else if let Some(id) = ctx.memory(|m| m.focused()) {
                ctx.memory_mut(|m| m.surrender_focus(id));
            }
            return true;
        }
        false
    }
    pub fn open_keyboard(&mut self, field: Id, value: String) {
        self.stop_repeat();
        self.keyboard = Some(Keyboard {
            field,
            value,
            index: 0,
            upper: false,
            symbols: false,
        });
    }
    pub fn prepare_input(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput, enabled: bool) {
        let owner = widgets(ctx);
        if owner.modal_input {
            self.stop_repeat();
            self.keyboard = None;
            return;
        }
        if !enabled || !raw.focused {
            self.pending.clear();
            self.held = None;
            if !enabled {
                self.keyboard = None;
            }
            return;
        }
        // A new pointer gesture takes ownership before synthesizing a repeat.
        if (!owner.navigation_focus && self.pending.is_empty())
            || raw.events.iter().any(|e| {
                matches!(
                    e,
                    Event::PointerButton { pressed: true, .. }
                        | Event::Touch { .. }
                        | Event::MouseWheel { .. }
                )
            })
        {
            self.held = None;
        }
        if let Some((control, next)) = &mut self.held {
            if Instant::now() >= *next {
                self.pending.push(control.clone());
                *next = Instant::now() + Duration::from_millis(120);
            }
            ctx.request_repaint_after(Duration::from_millis(30));
        }
        if !self.pending.is_empty() {
            edit_widgets(ctx, |w| w.navigation_focus = true);
        }
        for control in std::mem::take(&mut self.pending) {
            if self.keyboard.is_some() {
                self.keyboard_control(&control, ctx);
                continue;
            }
            let w = widgets(ctx);
            let focused = ctx.memory(|m| m.focused());
            if let Some(forward) = crate::deck_navigation::toolbar_direction(&control) {
                if !ctx.memory(|m| m.any_popup_open()) && !w.toolbar_items.is_empty() {
                    let items = &w.toolbar_items;
                    let current = focused.and_then(|id| items.iter().position(|&i| i == id));
                    let index = if forward {
                        current.map_or(0, |i| (i + 1) % items.len())
                    } else {
                        current
                            .unwrap_or(0)
                            .checked_sub(1)
                            .unwrap_or(items.len() - 1)
                    };
                    request_focus(ctx, items[index]);
                    self.held = None;
                }
                continue;
            }
            if let Some(popup) = w
                .popup
                .as_ref()
                .filter(|_| ctx.memory(|m| m.any_popup_open()))
            {
                if let Some(next) = crate::deck_navigation::menu_index(
                    focused
                        .and_then(|id| popup.items.iter().position(|i| *i == id))
                        .unwrap_or(0),
                    &control,
                    popup.items.len(),
                ) {
                    request_focus(ctx, popup.items[next]);
                    continue;
                }
                // Never send horizontal arrows to the page behind a list.
                if crate::deck_navigation::is_direction(&control) {
                    continue;
                }
            }
            if !ctx.memory(|m| m.any_popup_open()) {
                let in_toolbar = focused.is_some_and(|id| w.toolbar_items.contains(&id));
                if in_toolbar && crate::deck_navigation::is_direction(&control) {
                    self.held = None;
                    continue;
                }
                let items = &w.page_items;
                // A horizontal pad step must not move focus to a neighbouring button.
                if w.grid.is_none()
                    && matches!(
                        control.as_str(),
                        "DPadLeft" | "LeftStickLeft" | "DPadRight" | "LeftStickRight"
                    )
                    && focused.is_some_and(|id| items.contains(&id) && !w.sliders.contains(&id))
                {
                    self.held = None;
                    continue;
                }
                if let Some(grid) = w
                    .grid
                    .filter(|_| crate::deck_navigation::is_direction(&control))
                {
                    if let Some(index) =
                        focused.and_then(|id| items.iter().position(|item| *item == id))
                    {
                        let next = grid.step(index, items.len(), &control);
                        if let Some(&target) = items.get(next) {
                            request_focus(ctx, target);
                        }
                    }
                    continue;
                }
                let next = crate::deck_navigation::menu_index(
                    focused
                        .and_then(|id| items.iter().position(|item| *item == id))
                        .unwrap_or(0),
                    &control,
                    items.len(),
                )
                .map(|index| items[index]);
                if let Some(next) = next {
                    request_focus(ctx, next);
                    continue;
                }
            }

            match control.as_str() {
                "Escape" => key(raw, Key::Escape, false),
                "South" => {
                    if let Some((field, value)) =
                        focused.and_then(|id| w.text.get(&id).cloned().map(|v| (id, v)))
                    {
                        self.open_keyboard(field, value);
                    } else {
                        key(raw, Key::Enter, false);
                    }
                }
                "DPadUp" | "LeftStickUp" => key(raw, Key::Tab, true),
                "DPadDown" | "LeftStickDown" => key(raw, Key::Tab, false),
                "DPadLeft" | "LeftStickLeft" => key(raw, Key::ArrowLeft, false),
                "DPadRight" | "LeftStickRight" => key(raw, Key::ArrowRight, false),
                _ => {}
            }
        }
    }
    fn keyboard_control(&mut self, control: &str, ctx: &egui::Context) {
        let k = self.keyboard.as_mut().unwrap();
        if control == "North" {
            self.keyboard = None;
            return;
        }
        if let Some(index) = crate::deck_navigation::next_index(k.index, 46, 10, control) {
            k.index = index;
        }
        if control == "East" {
            k.symbols = !k.symbols;
        }
        if control == "South" {
            self.keyboard_action(ctx);
        }
    }
    fn keyboard_action(&mut self, ctx: &egui::Context) {
        let k = self.keyboard.as_mut().unwrap();
        match k.index {
            0..=39 => {
                let c = (if k.symbols { SYMBOLS } else { KEYS }).as_bytes()[k.index] as char;
                k.value
                    .push(if k.upper { c.to_ascii_uppercase() } else { c });
            }
            40 => k.upper = !k.upper,
            41 => k.value.push(' '),
            42 => {
                k.value.pop();
            }
            43 => k.value.clear(),
            44 => {
                let k = self.keyboard.take().unwrap();
                edit_widgets(ctx, |w| {
                    w.committed.insert(k.field, k.value);
                });
                ctx.memory_mut(|m| m.request_focus(k.field));
            }
            45 => {
                self.keyboard = None;
            }
            _ => {}
        }
    }
    pub fn show(&mut self, ctx: &egui::Context) {
        if widgets(ctx).modal_input {
            self.stop_repeat();
            self.keyboard = None;
            return;
        }
        edit_widgets(ctx, |w| {
            if !w.page_seen {
                w.page = None;
                w.grid = None;
                w.sliders.clear();
                w.page_items.clear();
            }
            if !w.toolbar_seen {
                w.toolbar_items.clear();
            }
        });
        if self.used && self.keyboard.is_none() && widgets(ctx).navigation_focus {
            if let Some(response) = ctx
                .memory(|m| m.focused())
                .filter(|id| {
                    !ctx.memory(|m| m.any_popup_open())
                        || widgets(ctx).popup.is_some_and(|p| p.items.contains(id))
                })
                .and_then(|id| ctx.read_response(id))
                .filter(|r| r.interact_rect.is_positive())
            {
                // Use the focused widget's layer and visible bounds, especially
                // for rows outside the viewport of a scrolling popup.
                let painter = ctx
                    .layer_painter(response.layer_id)
                    .with_clip_rect(response.interact_rect.expand(2.0));
                painter.rect_stroke(
                    response.rect.expand(2.0),
                    3.0,
                    egui::Stroke::new(2.0_f32, egui::Color32::from_rgb(80, 190, 255)),
                );
            }
        }
        if self.keyboard.is_none() {
            return;
        }
        let mut open = true;
        let mut clicked = None;
        let layout = KeyboardLayout::for_viewport(ctx.screen_rect().size());
        egui::Window::new("Keyboard")
            .id(Id::new("controller_keyboard"))
            .default_width(layout.width())
            .min_width(layout.width())
            .max_width(layout.width())
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .show(ctx, |ui| {
                let k = self.keyboard.as_ref().unwrap();
                ui.label(crate::controller_labels::text(
                    ctx,
                    "{South}: select · {North}: cancel · {East}: symbols",
                ));
                egui::ScrollArea::horizontal()
                    .id_source("controller_keyboard_value")
                    .stick_to_right(true)
                    .max_height(layout.font_size + 10.0)
                    .show(ui, |ui| {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(&k.value)
                                    .monospace()
                                    .size(layout.font_size),
                            )
                            .wrap(false),
                        );
                    });
                ui.separator();
                egui::Grid::new("controller_keys")
                    .min_col_width(layout.key.x)
                    .max_col_width(layout.key.x)
                    .spacing(egui::Vec2::splat(layout.gap))
                    .show(ui, |ui| {
                        ui.spacing_mut().button_padding.x = 2.0;
                        for index in 0..46 {
                            let label = if index < 40 {
                                let c = (if k.symbols { SYMBOLS } else { KEYS }).as_bytes()[index]
                                    as char;
                                if k.upper {
                                    c.to_ascii_uppercase().to_string()
                                } else {
                                    c.to_string()
                                }
                            } else {
                                ["Shift", "Space", "⌫", "Clear", "Apply", "Cancel"][index - 40]
                                    .into()
                            };
                            let tooltip = label.clone();
                            let label = if index >= 40 && layout.key.x < 44.0 {
                                ["⇧", "␣", "⌫", "×", "✓", "✕"][index - 40].to_owned()
                            } else {
                                label
                            };
                            if ui
                                .add_sized(
                                    layout.key,
                                    egui::SelectableLabel::new(
                                        k.index == index,
                                        egui::RichText::new(label).size(if index < 40 {
                                            layout.font_size
                                        } else {
                                            layout.font_size.min((layout.key.x * 0.26).max(10.0))
                                        }),
                                    ),
                                )
                                .on_hover_text(tooltip)
                                .clicked()
                            {
                                clicked = Some(index);
                            }
                            if (index + 1) % 10 == 0 {
                                ui.end_row();
                            }
                        }
                    });
            });
        if !open {
            self.keyboard = None;
        } else if let Some(index) = clicked {
            self.keyboard.as_mut().unwrap().index = index;
            self.keyboard_action(ctx);
        }
    }
}
const KEYS: &str = "1234567890qwertyuiopasdfghjkl-zxcvbnm_@.";
const SYMBOLS: &str = r#"!@#$%^&*()[]{}<>/\:;"'=+?,`~|-_. 0123456"#;
fn key(raw: &mut egui::RawInput, key: Key, shift: bool) {
    let modifiers = Modifiers {
        shift,
        ..Default::default()
    };
    raw.events.push(Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    });
    raw.events.push(Event::Key {
        key,
        physical_key: None,
        pressed: false,
        repeat: false,
        modifiers,
    });
}

pub fn apply_keyboard_edit(ui: &Ui, id: Id, value: &mut String) -> bool {
    let committed = ui.ctx().data_mut(|d| {
        d.get_temp_mut_or_default::<Widgets>(state_id())
            .committed
            .remove(&id)
    });
    let changed = committed.is_some();
    if let Some(text) = committed {
        *value = text;
    }
    changed
}
pub fn text_edit(ui: &mut Ui, value: &mut String, hint: &str) -> Response {
    text_edit_with_id(ui, ui.next_auto_id(), value, hint)
}

pub fn text_edit_with_id(ui: &mut Ui, id: Id, value: &mut String, hint: &str) -> Response {
    let changed = apply_keyboard_edit(ui, id, value);
    let mut response = ui.add(egui::TextEdit::singleline(value).id(id).hint_text(hint));
    if changed {
        response.mark_changed();
    }
    edit_widgets(ui.ctx(), |w| {
        w.text.insert(response.id, value.clone());
    });
    register_page_widget(ui, &response);
    if reveal_gained_focus(ui, &response) {
        response.scroll_to_me(Some(egui::Align::Center));
    }
    response
}

/// Preserve egui's real combo box, including mouse/keyboard behavior, while recording its focus scope.
pub struct ComboBox(egui::ComboBox);
impl ComboBox {
    pub fn from_id_source(source: impl Hash) -> Self {
        Self(egui::ComboBox::from_id_source(source))
    }
    pub fn selected_text(self, text: impl Into<WidgetText>) -> Self {
        Self(self.0.selected_text(text))
    }
    pub fn show_ui<R>(
        self,
        ui: &mut Ui,
        contents: impl FnOnce(&mut Ui) -> R,
    ) -> egui::InnerResponse<Option<R>> {
        let ctx = ui.ctx().clone();
        let old = widgets(&ctx).popup;
        edit_widgets(&ctx, |w| {
            w.collecting = Some(Vec::new());
        });
        let response = self.0.show_ui(ui, contents);
        let entries = widgets(&ctx).collecting.unwrap_or_default();
        edit_widgets(&ctx, |w| w.collecting = None);
        register_page_widget(ui, &response.response);
        if response.inner.is_some() && ctx.memory(|m| m.any_popup_open()) {
            let items: Vec<_> = entries.iter().map(|(id, _)| *id).collect();
            if old
                .as_ref()
                .is_none_or(|p| p.owner != response.response.id || p.items.is_empty())
            {
                if let Some((id, _)) = entries
                    .iter()
                    .find(|(_, selected)| *selected)
                    .or(entries.first())
                {
                    request_focus(&ctx, *id);
                }
            }
            edit_widgets(&ctx, |w| {
                w.popup = Some(Popup {
                    owner: response.response.id,
                    items,
                })
            });
        } else if old.is_some_and(|p| p.owner == response.response.id) {
            edit_widgets(&ctx, |w| w.popup = None);
        }
        if reveal_gained_focus(ui, &response.response) {
            response.response.scroll_to_me(Some(egui::Align::Center));
        }
        response
    }
}
/// Seed page navigation from the active tab without moving focus on later frames.
#[cfg(test)]
pub fn page_tab<T: PartialEq + Copy>(
    ui: &mut Ui,
    current: &mut T,
    value: T,
    text: impl Into<WidgetText>,
) -> Response {
    let response = selectable_value(ui, current, value, text);
    if response.enabled() && *current == value {
        edit_widgets(ui.ctx(), |w| {
            if w.page_collecting {
                w.last_page.get_or_insert(response.id);
            }
        });
    }
    response
}

pub fn selectable_value<T: PartialEq>(
    ui: &mut Ui,
    current: &mut T,
    value: T,
    text: impl Into<WidgetText>,
) -> Response {
    let selected = *current == value;
    let response = ui.selectable_value(current, value, text);
    register_page_widget(ui, &response);
    let collecting = widgets(ui.ctx()).collecting.is_some();
    if collecting && response.enabled() {
        edit_widgets(ui.ctx(), |w| {
            if let Some(entries) = &mut w.collecting {
                entries.push((response.id, selected));
            }
        });
        if reveal_gained_focus(ui, &response) {
            response.scroll_to_me(Some(egui::Align::Center));
        }
        if response.clicked() {
            let owner = widgets(ui.ctx()).popup.map(|p| p.owner);
            ui.memory_mut(|m| {
                m.close_popup();
                if let Some(owner) = owner {
                    m.request_focus(owner);
                }
            });
        }
    }
    response
}

/// The assistant owns navigation and its selected-row highlight while modal.
/// Drop stale widget focus instead of drawing its old rectangle over the window title.
pub fn claim_modal_input(ctx: &egui::Context) {
    edit_widgets(ctx, |w| w.modal_input = true);
    ctx.memory_mut(|memory| {
        if let Some(id) = memory.focused() {
            memory.surrender_focus(id);
        }
    });
}

pub fn begin_frame(ctx: &egui::Context) {
    let pointer = ctx.input(|i| {
        i.pointer.any_pressed()
            || i.pointer.any_released()
            || i.pointer.any_down()
            || i.any_touches()
            || i.events
                .iter()
                .any(|event| matches!(event, Event::Touch { .. }))
            || i.raw_scroll_delta != egui::Vec2::ZERO
    });
    let keyboard = ctx.input(|i| {
        i.events.iter().any(|e| {
            matches!(
                e,
                Event::Key {
                    key: Key::Tab
                        | Key::ArrowUp
                        | Key::ArrowDown
                        | Key::ArrowLeft
                        | Key::ArrowRight
                        | Key::Enter,
                    pressed: true,
                    ..
                }
            )
        })
    });
    let open = ctx.memory(|m| m.any_popup_open());
    edit_widgets(ctx, |w| {
        w.modal_input = false;
        if pointer {
            w.navigation_focus = false;
            w.reveal_focus = None;
        } else if keyboard {
            w.navigation_focus = true;
        }
        w.text.clear();
        w.page_seen = false;
        w.toolbar_seen = false;
        if !open {
            w.popup = None;
        }
    });
}

/// A separate focus section for the existing launcher toolbar.
pub fn toolbar_scope<R>(ui: &mut Ui, contents: impl FnOnce(&mut Ui) -> R) -> R {
    edit_widgets(ui.ctx(), |w| {
        w.toolbar_seen = true;
        w.toolbar_collecting = true;
        w.toolbar_items.clear();
    });
    let result = contents(ui);
    edit_widgets(ui.ctx(), |w| w.toolbar_collecting = false);
    result
}
/// Used only by launcher event routing, never by emulated game input.
pub fn toolbar_focused(ctx: &egui::Context) -> bool {
    ctx.memory(|m| m.focused())
        .is_some_and(|id| widgets(ctx).toolbar_items.contains(&id))
}

/// Page navigation excludes the launcher toolbar while popup controls retain
/// their own navigation scope. Mouse interaction continues to use real widgets.
pub fn page_scope<R>(ui: &mut Ui, id: impl Hash, contents: impl FnOnce(&mut Ui) -> R) -> R {
    // A new egui window measures its contents in a disabled pass.
    // Register focus only when its controls can receive input.
    if !ui.is_enabled() {
        return contents(ui);
    }
    let id = Id::new(id);
    let entering = widgets(ui.ctx()).page != Some(id);
    if entering {
        ui.memory_mut(|m| m.close_popup());
    }
    edit_widgets(ui.ctx(), |w| {
        w.page = Some(id);
        w.page_seen = true;
        w.sliders.clear();
        w.page_collecting = true;
        w.grid = None;
        w.page_items.clear();
        if entering {
            w.popup = None;
            w.last_page = None;
        }
    });
    let result = contents(ui);
    edit_widgets(ui.ctx(), |w| w.page_collecting = false);
    let state = widgets(ui.ctx());
    let focused = ui.memory(|m| m.focused());
    if !ui.memory(|m| m.any_popup_open())
        && (entering
            || (state.navigation_focus
                && !focused.is_some_and(|id| {
                    state.page_items.contains(&id) || state.toolbar_items.contains(&id)
                })))
    {
        if let Some(target) = state.page_target() {
            ui.memory_mut(|m| m.request_focus(target));
        }
    }
    let focused = ui.memory(|m| m.focused());
    edit_widgets(ui.ctx(), |w| {
        if focused.is_some_and(|id| w.page_items.contains(&id)) {
            w.last_page = focused;
        }
    });
    result
}

/// Size and Resume have dedicated shortcuts. Keep their mouse and keyboard focus
/// independent of the controller path from the cells to Clear.
pub fn grid_layout(
    ctx: &egui::Context,
    columns: usize,
    rows: usize,
    last_cell: usize,
    clear: &Response,
) {
    let cells = columns * rows;
    edit_widgets(ctx, |w| {
        if !w.page_collecting || cells == 0 || w.page_items.len() < cells {
            return;
        }
        w.page_items.truncate(cells);
        if clear.enabled() {
            w.page_items.push(clear.id);
        }
        w.grid = Some(GridFocus {
            columns,
            cells,
            last_cell: last_cell.min(cells - 1),
        });
    });
}

fn register_page_widget(ui: &Ui, response: &Response) {
    // Navigation requests focus before egui starts the next frame. Track that
    // request explicitly: gained_focus/read_response can miss clipped widgets.
    let reveal = widgets(ui.ctx()).reveal_focus == Some(response.id);
    if reveal {
        ui.scroll_to_rect(response.rect, Some(egui::Align::Center));
        edit_widgets(ui.ctx(), |w| w.reveal_focus = None);
    }
    if response.enabled() {
        edit_widgets(ui.ctx(), |w| {
            if w.toolbar_collecting
                && w.collecting.is_none()
                && !w.toolbar_items.contains(&response.id)
            {
                w.toolbar_items.push(response.id);
            }
            if w.page_collecting && w.collecting.is_none() && !w.page_items.contains(&response.id) {
                w.page_items.push(response.id);
            }
        });
    }
}

// Reveal controls only when focus changes. Persistent focus must not override
// wheel/scrollbar navigation on every frame; controller navigation still reveals
// each newly focused control.
pub fn scroll_focus(ui: &Ui) {
    if ui.memory(|m| m.any_popup_open()) {
        return;
    }
    if let Some(response) = ui
        .ctx()
        .memory(|m| m.focused())
        .and_then(|id| ui.ctx().read_response(id))
    {
        if reveal_gained_focus(ui, &response) {
            response.scroll_to_me(Some(egui::Align::Center));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn frame(ctx: &egui::Context, nav: &mut Navigation, ui: impl FnOnce(&mut Ui)) {
        let mut raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 700.0),
            )),
            ..Default::default()
        };
        nav.prepare_input(ctx, &mut raw, true);
        let _ = ctx.run(raw, |ctx| {
            begin_frame(ctx);
            egui::CentralPanel::default().show(ctx, ui);
        });
    }
    fn sections(ui: &mut Ui) -> ([Id; 2], [Id; 2]) {
        let toolbar = toolbar_scope(ui, |ui| {
            [button(ui, "Library").id, button(ui, "Settings").id]
        });
        let page = page_scope(ui, "sections_test", |ui| {
            [button(ui, "First").id, button(ui, "Save").id]
        });
        (toolbar, page)
    }
    #[test]
    fn page_enters_on_selected_tab_and_allows_navigation_without_switching() {
        let ctx = egui::Context::default();
        let mut nav = Navigation::default();
        let mut selected = true;
        let mut draw = |control: &str| {
            if !control.is_empty() {
                nav.press(control);
                nav.release(control);
            }
            let mut focus = None;
            frame(&ctx, &mut nav, |ui| {
                begin_frame(ui.ctx());
                let tabs = page_scope(ui, "platforms", |ui| {
                    [false, true].map(|tab| page_tab(ui, &mut selected, tab, "Tab").id)
                });
                focus = tabs.iter().position(|id| ui.memory(|m| m.has_focus(*id)));
            });
            (selected, focus)
        };
        assert_eq!(draw(""), (true, Some(1)));
        assert_eq!(draw("DPadUp"), (true, Some(0)));
        assert_eq!(draw("South"), (false, Some(0)));
        assert_eq!(draw("DPadDown"), (false, Some(1)));
        assert_eq!(draw("South"), (true, Some(1)));
    }

    #[test]
    fn modal_owner_drops_old_focus_overlay_and_pending_navigation() {
        let ctx = egui::Context::default();
        let mut nav = Navigation::default();
        let _ = ctx.run(Default::default(), |ctx| {
            begin_frame(ctx);
            ctx.memory_mut(|m| m.request_focus(Id::new("old_assign_button")));
            nav.press("DPadDown");
            claim_modal_input(ctx);
            nav.show(ctx);
            assert!(ctx.memory(|m| m.focused()).is_none());
            assert!(nav.pending.is_empty());
            assert!(nav.held.is_none());
        });
    }
    #[test]
    fn clicking_unregistered_diagram_input_does_not_jump_to_page_start_after_scrolling() {
        let ctx = egui::Context::default();
        ctx.style_mut(|s| s.animation_time = 0.0);
        let mut offset = 0.;
        let mut target = egui::Rect::NOTHING;
        let mut draw = |events: Vec<Event>, forced: Option<f32>| {
            let _ = ctx.run(
                egui::RawInput {
                    events,
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(640., 480.),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    begin_frame(ctx);
                    egui::CentralPanel::default().show(ctx, |ui| {
                        page_scope(ui, "diagram_scroll", |ui| {
                            let mut scroll = egui::ScrollArea::vertical()
                                .id_source("diagram_scroll_body")
                                .max_height(140.);
                            if let Some(value) = forced {
                                scroll = scroll.vertical_scroll_offset(value);
                            }
                            let out = scroll.show(ui, |ui| {
                                button(ui, "Assign an input");
                                ui.add_space(440.);
                                // Skin hotspots use real egui focus, outside the tab list.
                                target = ui.button("Diagram input").rect;
                                ui.add_space(440.);
                            });
                            offset = out.state.offset.y;
                        })
                    });
                },
            );
            (offset, target.center())
        };
        draw(vec![], None);
        draw(vec![], None);
        let (before, point) = draw(vec![], Some(430.));
        assert!(before > 400.);
        for pressed in [true, false] {
            draw(
                vec![
                    Event::PointerMoved(point),
                    Event::PointerButton {
                        pos: point,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
                None,
            );
        }
        let (after, _) = draw(vec![], None);
        assert!(
            (after - before).abs() < 1.,
            "click changed scroll offset: {before} -> {after}"
        );
    }
    #[test]
    fn controller_reveals_offscreen_rows_in_nested_settings_scroll_area() {
        let ctx = egui::Context::default();
        ctx.style_mut(|style| style.animation_time = 0.0);
        let mut nav = Navigation::default();
        let mut offset = 0.0;
        let mut target_visible = false;
        let mut draw = |ui: &mut Ui| {
            page_scope(ui, "long_settings", |ui| {
                let output = egui::ScrollArea::vertical()
                    .max_height(160.0)
                    .show(ui, |ui| {
                        egui::Grid::new("settings_rows").show(ui, |ui| {
                            for row in 0..40 {
                                ui.label(format!("Setting {row}"));
                                let response = button(ui, format!("Value {row}"));
                                if row == 30 {
                                    target_visible = ui.clip_rect().contains_rect(response.rect);
                                }
                                ui.end_row();
                            }
                        });
                    });
                offset = output.state.offset.y;
            });
        };
        frame(&ctx, &mut nav, &mut draw);
        for _ in 0..30 {
            nav.press("DPadDown");
            frame(&ctx, &mut nav, &mut draw);
            nav.release("DPadDown");
        }
        frame(&ctx, &mut nav, &mut draw);
        frame(&ctx, &mut nav, &mut draw);
        assert!(
            offset > 0.0,
            "controller navigation must scroll the section"
        );
        assert!(target_visible, "the focused row must be fully visible");
    }

    #[test]
    fn native_touch_suspends_controller_focus_repair_until_navigation_resumes() {
        let ctx = egui::Context::default();
        let mut nav = Navigation::default();
        frame(&ctx, &mut nav, |ui| {
            sections(ui);
        });
        edit_widgets(&ctx, |w| {
            w.navigation_focus = true;
            w.reveal_focus = Some(Id::new("old_navigation_target"));
        });
        for phase in [
            egui::TouchPhase::Start,
            egui::TouchPhase::Move,
            egui::TouchPhase::End,
            egui::TouchPhase::Cancel,
        ] {
            let _ = ctx.run(
                egui::RawInput {
                    events: vec![Event::Touch {
                        device_id: egui::TouchDeviceId(0),
                        id: egui::TouchId(1),
                        phase,
                        pos: egui::pos2(500.0, 200.0),
                        force: None,
                    }],
                    ..Default::default()
                },
                |ctx| {
                    begin_frame(ctx);
                    assert!(!widgets(ctx).navigation_focus);
                    assert!(widgets(ctx).reveal_focus.is_none());
                },
            );
        }
        nav.press("DPadDown");
        frame(&ctx, &mut nav, |ui| {
            sections(ui);
        });
        assert!(widgets(&ctx).navigation_focus);
    }

    #[test]
    fn repeated_touch_scrolls_keep_their_offset_between_gestures() {
        let ctx = egui::Context::default();
        ctx.style_mut(|s| s.animation_time = 0.0);
        let mut time = 0.0;
        let mut draw = |events: Vec<Event>| {
            time += 1.0 / 60.0;
            let mut offset = 0.0;
            let _ = ctx.run(
                egui::RawInput {
                    time: Some(time),
                    events,
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(640.0, 480.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    begin_frame(ctx);
                    egui::CentralPanel::default().show(ctx, |ui| {
                        page_scope(ui, "touch_scroll_settings", |ui| {
                            let output =
                                egui::ScrollArea::vertical()
                                    .max_height(300.0)
                                    .show(ui, |ui| {
                                        for row in 0..60 {
                                            button(ui, format!("Setting {row}"));
                                        }
                                        scroll_focus(ui);
                                    });
                            offset = output.state.offset.y;
                        });
                    });
                },
            );
            offset
        };
        let pointer = |y, pressed| Event::PointerButton {
            pos: egui::pos2(500.0, y),
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        draw(vec![]);
        draw(vec![]);
        for _ in 0..3 {
            let before = draw(vec![]);
            let start = draw(vec![
                Event::PointerMoved(egui::pos2(500.0, 260.0)),
                pointer(260.0, true),
            ]);
            assert!(
                start >= before - 1.0,
                "new touch reset scroll: {before} -> {start}"
            );
            let after = draw(vec![Event::PointerMoved(egui::pos2(500.0, 100.0))]);
            assert!(
                after > start + 100.0,
                "drag did not scroll: {start} -> {after}"
            );
            // Settle the finger before release to remove inertia from this check.
            for _ in 0..10 {
                draw(vec![]);
            }
            draw(vec![pointer(100.0, false), Event::PointerGone]);
        }
    }

    #[test]
    fn f6_does_not_switch_sections_or_get_consumed() {
        let ctx = egui::Context::default();
        let mut nav = Navigation::default();
        let mut target = Id::NULL;
        frame(&ctx, &mut nav, |ui| {
            let (_, page) = sections(ui);
            target = page[0];
        });
        ctx.memory_mut(|m| m.request_focus(target));
        let mut raw = egui::RawInput::default();
        raw.events.push(Event::Key {
            key: Key::F6,
            physical_key: Some(Key::F6),
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        });
        nav.prepare_input(&ctx, &mut raw, true);
        assert_eq!(ctx.memory(|m| m.focused()), Some(target));
        assert_eq!(raw.events.len(), 1);
    }

    #[test]
    fn only_triggers_enter_the_toolbar_and_back_restores_the_page() {
        let ctx = egui::Context::default();
        let mut nav = Navigation::default();
        let mut ids = ([Id::NULL; 2], [Id::NULL; 2]);
        frame(&ctx, &mut nav, |ui| ids = sections(ui));
        for (control, id) in [
            ("DPadDown", ids.1[1]),
            ("LeftThumb", ids.1[1]),
            ("RightTrigger2", ids.0[0]),
            ("DPadRight", ids.0[0]),
            ("LeftThumb", ids.0[0]),
            ("RightTrigger2", ids.0[1]),
        ] {
            nav.press(control);
            nav.release(control);
            frame(&ctx, &mut nav, |ui| {
                sections(ui);
            });
            assert_eq!(ctx.memory(|m| m.focused()), Some(id), "{control}");
        }
        assert!(nav.back(&ctx));
        assert_eq!(ctx.memory(|m| m.focused()), Some(ids.1[1]));
    }

    #[test]
    fn pointer_stops_direction_repeat_before_focus_changes() {
        let ctx = egui::Context::default();
        let mut nav = Navigation::default();
        nav.press("DPadDown");
        nav.prepare_input(&ctx, &mut egui::RawInput::default(), true);
        nav.held.as_mut().unwrap().1 = Instant::now();
        let mut raw = egui::RawInput::default();
        raw.events.push(Event::PointerButton {
            pos: egui::Pos2::ZERO,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        });
        nav.prepare_input(&ctx, &mut raw, true);
        assert!(nav.held.is_none());
        assert_eq!(raw.events.len(), 1);
    }

    #[test]
    fn settings_page_takes_focus_from_toolbar_and_keeps_controller_navigation_inside() {
        fn settings(ui: &mut Ui, checked: &mut bool, selected: &mut u8) -> (Id, Id, Id) {
            button(ui, "Game library");
            page_scope(ui, "settings", |ui| {
                let checkbox = checkbox(ui, checked, "Enabled").id;
                add_enabled(ui, false, egui::Button::new("Disabled"));
                let combo = ComboBox::from_id_source("quality")
                    .selected_text(selected.to_string())
                    .show_ui(ui, |ui| {
                        selectable_value(ui, selected, 0, "Low");
                        selectable_value(ui, selected, 1, "High");
                    })
                    .response
                    .id;
                let save = button(ui, "Save").id;
                (checkbox, combo, save)
            })
        }
        let ctx = egui::Context::default();
        let mut nav = Navigation::default();
        let mut checked = false;
        let mut selected = 0;
        let mut ids = (Id::NULL, Id::NULL, Id::NULL);
        let mut toolbar = Id::NULL;
        frame(&ctx, &mut nav, |ui| {
            toolbar = button(ui, "Game library").id;
        });
        ctx.memory_mut(|m| m.request_focus(toolbar));
        frame(&ctx, &mut nav, |ui| {
            ids = settings(ui, &mut checked, &mut selected);
        });
        assert_eq!(ctx.memory(|m| m.focused()), Some(ids.0));
        nav.press("DPadDown");
        frame(&ctx, &mut nav, |ui| {
            settings(ui, &mut checked, &mut selected);
        });
        assert_eq!(ctx.memory(|m| m.focused()), Some(ids.1));
        nav.press("South");
        frame(&ctx, &mut nav, |ui| {
            settings(ui, &mut checked, &mut selected);
        });
        assert!(menu_open(&ctx));
        // The first egui popup pass only measures its disabled contents.
        frame(&ctx, &mut nav, |ui| {
            settings(ui, &mut checked, &mut selected);
        });
        nav.press("DPadDown");
        frame(&ctx, &mut nav, |ui| {
            settings(ui, &mut checked, &mut selected);
        });
        nav.press("South");
        frame(&ctx, &mut nav, |ui| {
            settings(ui, &mut checked, &mut selected);
        });
        assert_eq!(selected, 1);
        assert!(!menu_open(&ctx));
        nav.press("DPadDown");
        frame(&ctx, &mut nav, |ui| {
            settings(ui, &mut checked, &mut selected);
        });
        assert_eq!(ctx.memory(|m| m.focused()), Some(ids.2));
        nav.press("DPadDown");
        frame(&ctx, &mut nav, |ui| {
            settings(ui, &mut checked, &mut selected);
        });
        assert_eq!(ctx.memory(|m| m.focused()), Some(ids.0));
        nav.press("South");
        frame(&ctx, &mut nav, |ui| {
            settings(ui, &mut checked, &mut selected);
        });
        assert!(checked);
    }

    #[test]
    fn controller_a_toggles_real_checkbox_and_down_moves_focus() {
        let ctx = egui::Context::default();
        let mut nav = Navigation::default();
        let mut checked = false;
        let mut checkbox = Id::NULL;
        let mut button = Id::NULL;
        frame(&ctx, &mut nav, |ui| {
            checkbox = ui.checkbox(&mut checked, "Enabled").id;
            button = ui.button("Save").id;
        });
        ctx.memory_mut(|m| m.request_focus(checkbox));
        nav.press("South");
        frame(&ctx, &mut nav, |ui| {
            ui.checkbox(&mut checked, "Enabled");
            let _ = ui.button("Save");
        });
        assert!(checked);
        nav.press("South");
        frame(&ctx, &mut nav, |ui| {
            ui.checkbox(&mut checked, "Enabled");
            let _ = ui.button("Save");
        });
        assert!(!checked);
        nav.press("DPadDown");
        nav.release("DPadDown");
        frame(&ctx, &mut nav, |ui| {
            ui.checkbox(&mut checked, "Enabled");
            let _ = ui.button("Save");
        });
        assert_eq!(ctx.memory(|m| m.focused()), Some(button));
    }
    #[test]
    fn controller_combobox_selects_closes_and_back_restores_owner_without_changing_value() {
        let ctx = egui::Context::default();
        let mut nav = Navigation::default();
        let mut value = 1;
        let mut owner = Id::NULL;
        let draw = |ui: &mut Ui, value: &mut i32| {
            ComboBox::from_id_source("quality")
                .selected_text(value.to_string())
                .show_ui(ui, |ui| {
                    for i in 0..3 {
                        selectable_value(ui, value, i, i.to_string());
                    }
                })
                .response
                .id
        };
        frame(&ctx, &mut nav, |ui| owner = draw(ui, &mut value));
        ctx.memory_mut(|m| m.request_focus(owner));
        nav.press("South");
        frame(&ctx, &mut nav, |ui| {
            draw(ui, &mut value);
        });
        assert!(ctx.memory(|m| m.any_popup_open()));
        // egui sizes a newly created popup in a disabled first pass.
        frame(&ctx, &mut nav, |ui| {
            draw(ui, &mut value);
        });
        let popup = widgets(&ctx).popup.unwrap();
        assert_eq!(ctx.memory(|m| m.focused()), Some(popup.items[1]));
        nav.press("DPadDown");
        nav.release("DPadDown");
        frame(&ctx, &mut nav, |ui| {
            draw(ui, &mut value);
        });
        nav.press("South");
        frame(&ctx, &mut nav, |ui| {
            draw(ui, &mut value);
        });
        assert_eq!(value, 2);
        assert!(!ctx.memory(|m| m.any_popup_open()));
        assert_eq!(ctx.memory(|m| m.focused()), Some(owner));
        nav.press("South");
        frame(&ctx, &mut nav, |ui| {
            draw(ui, &mut value);
        });
        assert!(nav.back(&ctx));
        assert_eq!(value, 2);
        assert_eq!(ctx.memory(|m| m.focused()), Some(owner));
        assert!(!nav.back(&ctx));
    }
    #[test]
    fn keyboard_is_one_third_larger_and_adapts_to_small_viewports() {
        let deck = KeyboardLayout::for_viewport(egui::vec2(1280.0, 800.0));
        assert_eq!(deck.key, egui::vec2(64.0, 40.0));
        assert!(deck.font_size > 14.0);
        for size in [
            egui::vec2(320.0, 480.0),
            egui::vec2(640.0, 360.0),
            egui::vec2(800.0, 480.0),
            egui::vec2(1280.0, 800.0),
        ] {
            let layout = KeyboardLayout::for_viewport(size);
            assert!(layout.width() <= size.x - 48.0 + 0.01);
            assert!(layout.key.y * 5.0 + layout.gap * 4.0 + 152.0 <= size.y + 0.01);
        }
    }

    #[test]
    fn keyboard_window_keeps_apply_and_cancel_inside_small_screens() {
        for size in [
            egui::vec2(320.0, 480.0),
            egui::vec2(640.0, 360.0),
            egui::vec2(1280.0, 800.0),
        ] {
            let ctx = egui::Context::default();
            let mut nav = Navigation::default();
            nav.keyboard = Some(Keyboard {
                field: Id::new("value"),
                value: "A long folder name for import".repeat(4),
                index: 44,
                upper: false,
                symbols: false,
            });
            for _ in 0..3 {
                let raw = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                    ..Default::default()
                };
                let _ = ctx.run(raw, |ctx| nav.show(ctx));
            }
            let rect = ctx
                .memory(|m| m.area_rect(Id::new("controller_keyboard")))
                .unwrap();
            assert!(
                rect.left() >= 0.0
                    && rect.top() >= 0.0
                    && rect.right() <= size.x
                    && rect.bottom() <= size.y,
                "keyboard {rect:?} outside {size:?}"
            );
        }
    }

    #[test]
    fn virtual_keyboard_commits_only_on_apply_and_cancels_with_north() {
        assert_eq!(KEYS.len(), 40);
        assert_eq!(SYMBOLS.len(), 40);
        let ctx = egui::Context::default();
        let mut nav = Navigation::default();
        let mut text = "City".to_owned();
        let mut field = Id::NULL;
        frame(&ctx, &mut nav, |ui| field = text_edit(ui, &mut text, "").id);
        ctx.memory_mut(|m| m.request_focus(field));
        nav.press("South");
        frame(&ctx, &mut nav, |ui| {
            text_edit(ui, &mut text, "");
        });
        assert!(nav.keyboard_open());
        nav.keyboard.as_mut().unwrap().value = "Ville été".into();
        nav.keyboard.as_mut().unwrap().index = 44;
        nav.press("South");
        let mut changed = false;
        frame(&ctx, &mut nav, |ui| {
            changed = text_edit(ui, &mut text, "").changed()
        });
        assert_eq!(text, "Ville été");
        assert!(changed);
        assert!(!nav.keyboard_open());
        nav.press("South");
        frame(&ctx, &mut nav, |ui| {
            text_edit(ui, &mut text, "");
        });
        nav.keyboard.as_mut().unwrap().value = "Discarded".into();
        nav.press("North");
        frame(&ctx, &mut nav, |ui| {
            text_edit(ui, &mut text, "");
        });
        assert_eq!(text, "Ville été");
        assert!(!nav.keyboard_open());
    }
}

pub fn menu_open(ctx: &egui::Context) -> bool {
    ctx.memory(|m| m.any_popup_open())
}

fn register(ui: &Ui, response: &Response, close: bool) {
    register_page_widget(ui, response);
    if response.enabled() {
        edit_widgets(ui.ctx(), |w| {
            if let Some(entries) = &mut w.collecting {
                entries.push((response.id, false));
            }
        });
    }
    if reveal_gained_focus(ui, response) {
        response.scroll_to_me(Some(egui::Align::Center));
    }
    if close && response.clicked() && widgets(ui.ctx()).collecting.is_some() {
        let owner = widgets(ui.ctx()).popup.map(|p| p.owner);
        ui.memory_mut(|m| {
            m.close_popup();
            if let Some(owner) = owner {
                m.request_focus(owner);
            }
        });
    }
}
pub fn button(ui: &mut Ui, text: impl Into<WidgetText>) -> Response {
    let r = ui.button(text);
    register(ui, &r, true);
    r
}
/// Register custom focusable widgets without changing their appearance/behavior.
pub fn track_focus(ui: &Ui, response: &Response) {
    register_page_widget(ui, response);
    if reveal_gained_focus(ui, response) {
        response.scroll_to_me(Some(egui::Align::Center));
    }
}
pub fn sized_button(ui: &mut Ui, size: egui::Vec2, text: impl Into<WidgetText>) -> Response {
    let r = ui.add_sized(size, egui::Button::new(text).wrap(true));
    register(ui, &r, true);
    r
}
pub fn add_sized_enabled(
    ui: &mut Ui,
    enabled: bool,
    size: egui::Vec2,
    widget: impl egui::Widget,
) -> Response {
    let response = ui
        .add_enabled_ui(enabled, |ui| ui.add_sized(size, widget))
        .inner;
    register(ui, &response, true);
    response
}
pub fn slider(ui: &mut Ui, slider: egui::Slider<'_>) -> Response {
    let response = ui.add(slider);
    track_focus(ui, &response);
    if response.enabled() {
        edit_widgets(ui.ctx(), |w| w.sliders.push(response.id));
    }
    response
}

pub fn checkbox(ui: &mut Ui, value: &mut bool, text: impl Into<WidgetText>) -> Response {
    let r = ui.checkbox(value, text);
    register(ui, &r, true);
    r
}
pub fn add_enabled(ui: &mut Ui, enabled: bool, widget: impl egui::Widget) -> Response {
    let r = ui.add_enabled(enabled, widget);
    register(ui, &r, true);
    r
}
pub fn hyperlink_to(ui: &mut Ui, text: impl Into<WidgetText>, url: impl ToString) -> Response {
    let r = ui.hyperlink_to(text, url);
    register(ui, &r, true);
    r
}

#[cfg(test)]
mod grid_tests {
    use super::*;
    #[test]
    fn spatial_grid_clamps_edges_and_returns_to_the_same_column() {
        let grid = GridFocus {
            columns: 4,
            cells: 12,
            last_cell: 9,
        };
        for source in ["DPad", "LeftStick"] {
            let step = |at, dir| grid.step(at, 13, &format!("{source}{dir}"));
            assert_eq!(step(3, "Right"), 3);
            assert_eq!(step(4, "Left"), 4);
            assert_eq!(step(1, "Up"), 1);
            assert_eq!(step(5, "Down"), 9);
            assert_eq!(step(9, "Down"), 12);
            assert_eq!(step(12, "Up"), 9);
            assert_eq!(grid.step(9, 12, &format!("{source}Down")), 9);
        }
    }
}

#[cfg(test)]
mod mixed_input_tests {
    use super::*;
    use egui::{Modifiers, PointerButton, RawInput, TouchDeviceId, TouchId, TouchPhase};
    fn run(touch: bool) {
        let ctx = egui::Context::default();
        let mut nav = Navigation::default();
        let mut enabled = false;
        let mut gain = 3u8;
        let mut frame = |control: &str, events: Vec<Event>| {
            if !control.is_empty() {
                nav.press(control);
                nav.release(control);
            }
            let mut raw = RawInput {
                events,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(640., 480.),
                )),
                ..Default::default()
            };
            nav.prepare_input(&ctx, &mut raw, true);
            let mut rect = egui::Rect::NOTHING;
            let _ = ctx.run(raw, |ctx| {
                begin_frame(ctx);
                egui::CentralPanel::default().show(ctx, |ui| {
                    page_scope(ui, "mixed", |ui| {
                        rect = checkbox(ui, &mut enabled, "Enable").rect;
                        slider(ui, egui::Slider::new(&mut gain, 0..=10));
                    });
                });
                nav.show(ctx);
            });
            (rect, enabled, gain)
        };
        let pos = frame("", vec![]).0.center();
        let owner = ctx.memory(|m| m.focused());
        frame("DPadRight", vec![]);
        assert_eq!(ctx.memory(|m| m.focused()), owner);
        frame("DPadDown", vec![]);
        assert_eq!(frame("DPadRight", vec![]).2, 4);
        for pressed in [true, false] {
            let mut events = vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ];
            if touch {
                events.push(Event::Touch {
                    device_id: TouchDeviceId(1),
                    id: TouchId(1),
                    pos,
                    phase: if pressed {
                        TouchPhase::Start
                    } else {
                        TouchPhase::End
                    },
                    force: None,
                });
            }
            let (_, checked, value) = frame("", events);
            assert_eq!(checked, !pressed);
            assert_eq!(value, 4);
        }
        let key = |key, pressed| Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        frame("", vec![key(Key::Tab, true), key(Key::Tab, false)]);
        frame("", vec![]);
        let focus = ctx.memory(|m| m.focused()).unwrap();
        let r = ctx.read_response(focus).unwrap();
        if r.rect.contains(pos) {
            assert!(!frame("", vec![key(Key::Enter, true), key(Key::Enter, false)]).1);
        } else {
            assert_eq!(
                frame(
                    "",
                    vec![key(Key::ArrowLeft, true), key(Key::ArrowLeft, false)]
                )
                .2,
                3
            );
        }
    }
    #[test]
    fn mouse_after_controller() {
        run(false);
    }
    #[test]
    fn touch_after_controller() {
        run(true);
    }
}
