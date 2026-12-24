//! egui application: library screen, settings, per-game sheet.

mod application_files;
mod async_reply;
mod cards;
mod components;
mod import_prompts;
mod launch;
mod pointer;
mod presentation;
use components::*;
mod frame_dialogs;
mod frame_policy;
mod frame_update;
mod frame_view;
mod gamepad_input;
mod gamepad_navigation;
mod held_buttons;
mod import_review;
mod input_routing;
mod keyboard_input;
mod library_events;
mod session_events;

use async_reply::PendingReply;
use held_buttons::{translated_key_text, HeldButtons, InputSource};
#[cfg(test)]
use keyboard_input::windows_ce_virtual_key;

#[path = "add_data_prompt.rs"]
mod add_data_prompt;
#[path = "add_data_ui.rs"]
mod add_data_ui;
#[path = "import_setup_ui.rs"]
mod import_setup_ui;
#[path = "stylus_controls_ui.rs"]
mod stylus_controls_ui;
use add_data_prompt::{DataPrompt, FolderRequest};
#[path = "library_search.rs"]
mod library_search;
#[path = "title_scroll.rs"]
mod title_scroll;
use pocket_library::gpu_profile::DisplayChoices;
use pocket_library::stylus_grid::{ControlsMode, GridRouter, HostInput};
use pocket_library::{analyze_game, GameAnalysis};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};
use stylus_controls_ui::StylusEditor;

use eframe::egui::{self, Color32, Mesh, Pos2, Rect, RichText, ScrollArea, Sense, Vec2};
use egui_extras::image::load_image_bytes;

use pocket_core::kernel::InputEvent;
use pocket_library::{
    is_gizmondo_game, DpadDeadzone, GameEntry, GameSettings, GuestButton, LauncherConfig, Library,
    PreparedImport, RotationPref, ScreenPref, TiltInput,
};

use crate::runner::{FrameSnapshot, InputCommand, RunOutcome, Runner, SystemMediaView};
use pocket_core::winceapi::SystemMediaCommand;

#[derive(Clone)]
struct TitleMarquee {
    title: String,
    width: f32,
    started: f64,
}

/// Clip the full laid-out title rather than truncating or splitting its text.
fn library_title(ui: &mut egui::Ui, game_id: &str, title: &str) {
    let text = egui::WidgetText::from(RichText::new(title).strong().size(16.0));
    let galley = text.into_galley(ui, Some(false), f32::INFINITY, egui::TextStyle::Body);
    let width = ui.available_width().max(0.0);
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(width, galley.size().y), Sense::hover());
    response.on_hover_text(title);
    if !ui.is_rect_visible(rect) {
        return;
    }
    let overflow = galley.size().x - width;
    let id = egui::Id::new(("library_title_marquee", game_id));
    let mut offset = 0.0;
    if overflow > 0.5 {
        let now = ui.input(|i| i.time);
        let elapsed = ui.ctx().data_mut(|data| {
            let mut state = data
                .get_temp::<TitleMarquee>(id)
                .unwrap_or_else(|| TitleMarquee {
                    title: title.to_owned(),
                    width,
                    started: now,
                });
            if state.title != title || (state.width - width).abs() > 0.5 {
                state = TitleMarquee {
                    title: title.to_owned(),
                    width,
                    started: now,
                };
            }
            let elapsed = now - state.started;
            data.insert_temp(id, state);
            elapsed
        });
        let frame = title_scroll::frame(elapsed, overflow);
        offset = frame.offset;
        if let Some(delay) = frame.repaint_after {
            ui.ctx().request_repaint_after(delay);
        }
    } else {
        ui.ctx().data_mut(|data| data.remove::<TitleMarquee>(id));
    }
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    painter.galley(
        rect.min - Vec2::new(offset, 0.0),
        galley,
        ui.visuals().strong_text_color(),
    );
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UpscaleFilter {
    None,
    Reconstruction,
    Smaa,
    SmaaSoft,
    Xbrz,
    Bicubic,
    Lanczos,
    Bilinear,
    Nearest,
}
const GAME_MENU_LABELS: [&str; 8] = [
    "Information",
    "Start",
    "Rename...",
    "Settings",
    "Add/Replace Data",
    "Switch Launch Executable",
    "Remove",
    "Application ID",
];

impl UpscaleFilter {
    const ALL: [Self; 9] = [
        Self::None,
        Self::Reconstruction,
        Self::Smaa,
        Self::SmaaSoft,
        Self::Xbrz,
        Self::Bicubic,
        Self::Lanczos,
        Self::Bilinear,
        Self::Nearest,
    ];
    fn id(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Reconstruction => "reconstruction",
            Self::Smaa => "smaa",
            Self::SmaaSoft => "smaa_soft",
            Self::Xbrz => "xbrz",
            Self::Bicubic => "bicubic",
            Self::Lanczos => "lanczos",
            Self::Bilinear => "bilinear",
            Self::Nearest => "nearest",
        }
    }
    fn from_id(id: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|f| f.id() == id)
            .unwrap_or(Self::None)
    }
    fn label(self) -> &'static str {
        match self {
            Self::None => "No filter",
            Self::Reconstruction => "GPU reconstruction (sharp contours; GPU)",
            Self::Smaa => "SMAA + reconstruction (anti-aliasing; GPU)",
            Self::SmaaSoft => "SMAA + bilinear (very soft; GPU)",
            Self::Xbrz => "xBRZ ×3 (smooth 2D; CPU intensive)",
            Self::Bicubic => "Bicubic (balanced; moderate cost)",
            Self::Lanczos => "Lanczos (sharp; intensive)",
            Self::Bilinear => "Bilinear (soft; fast)",
            Self::Nearest => "Nearest (crisp pixels; fastest)",
        }
    }
    fn toolbar_label(self) -> &'static str {
        match self {
            Self::None => "No filter",
            Self::Reconstruction => "Reconstruction",
            Self::Smaa => "SMAA",
            Self::SmaaSoft => "SMAA soft",
            Self::Xbrz => "xBRZ ×3",
            Self::Bicubic => "Bicubic",
            Self::Lanczos => "Lanczos",
            Self::Bilinear => "Bilinear",
            Self::Nearest => "Nearest",
        }
    }
    fn stepped(self, forward: bool) -> Self {
        let index = Self::ALL
            .iter()
            .position(|filter| *filter == self)
            .unwrap_or(0);
        let next = if forward {
            (index + 1) % Self::ALL.len()
        } else {
            (index + Self::ALL.len() - 1) % Self::ALL.len()
        };
        Self::ALL[next]
    }

    fn gpu_filter(self) -> i32 {
        match self {
            Self::None | Self::Nearest => 0,
            Self::Bilinear => 1,
            Self::Bicubic => 2,
            Self::Reconstruction => 3,
            Self::Lanczos => 4,
            Self::Smaa => 5,
            Self::Xbrz => 6,
            Self::SmaaSoft => 7,
        }
    }

    fn image_filter(self) -> image::imageops::FilterType {
        match self {
            Self::Reconstruction | Self::Smaa | Self::Xbrz | Self::Bicubic => {
                image::imageops::FilterType::CatmullRom
            }
            Self::Lanczos => image::imageops::FilterType::Lanczos3,
            Self::Bilinear | Self::SmaaSoft => image::imageops::FilterType::Triangle,
            Self::None | Self::Nearest => image::imageops::FilterType::Nearest,
        }
    }
}

/// Library window state is independent of temporary game sizing/fullscreen.
#[derive(Clone, Copy, Debug)]
struct LibraryViewport {
    fullscreen: bool,
    maximized: bool,
    size: Option<Vec2>,
    position: Option<Pos2>,
}
impl LibraryViewport {
    fn capture(ctx: &egui::Context) -> Self {
        ctx.input(|input| {
            let viewport = input.viewport();
            Self {
                fullscreen: viewport.fullscreen.unwrap_or(false),
                maximized: viewport.maximized.unwrap_or(false),
                size: viewport.inner_rect.map(|rect| rect.size()),
                position: viewport.outer_rect.map(|rect| rect.min),
            }
        })
    }
    /// Wait for native mode acknowledgements before requesting window geometry.
    /// Resizing a still-fullscreen surface can leave a small backbuffer in a
    /// fullscreen Windows window. Game F12 restore sizes must not compete here.
    fn restore(self, ctx: &egui::Context) -> bool {
        let actual = Self::capture(ctx);
        if actual.fullscreen != self.fullscreen {
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.fullscreen));
            ctx.request_repaint_after(Duration::from_millis(16));
            return false;
        }
        if self.fullscreen {
            return true;
        }
        if actual.maximized != self.maximized {
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(self.maximized));
            ctx.request_repaint_after(Duration::from_millis(16));
            return false;
        }
        if !self.maximized {
            if let Some(position) = self.position {
                ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(position));
            }
            if let Some(size) = self.size {
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
            }
        }
        ctx.request_repaint();
        true
    }
}

// Virtual button layout for the Run screen — modelled after the
// j2me-loader gamepad: a D-pad on the left and three action buttons
// (A / B / Start) on the right. Pressing a button sends a
// `WM_KEYDOWN`/`WM_KEYUP` pair down to the guest.
//
// Which virtual-key code each button sends lives on
// [`pocket_library::GuestButton`], shared with the Android pad and with
// the keybinding editor, and is pinned against
// `pocket_core::kernel::gapi` — the table `gx.dll`'s `GXGetDefaultKeys`
// hands the guest — by `guest_button_vks_match_the_gapi_table` below.

// Prefer retained GPU frames when the UI and guest contexts can share them.
// Unsupported sharing and consumers requiring CPU pixels keep the CPU path.
const SHARED_PRESENTATION_READY: bool = true;

// The identity and capture caption always belong to the same worker.
struct RunningGame {
    id: String,
    display_name: String,
}

fn toolbar_game_id<'a>(
    running: Option<&'a RunningGame>,
    selected: Option<&'a str>,
) -> Option<&'a str> {
    running.map(|game| game.id.as_str()).or(selected)
}

struct SnapshotSlotStatus {
    game_id: String,
    timestamp: Option<u64>,
}

/// Top-level egui app.
pub struct PocketLauncher {
    notifications: RuntimeNotices,
    startup: StartupPrompts,
    grid: GridSession,
    stylus: StylusInput,
    presentation: FramePresentation,
    pad: Gamepads,
    imports: ImportQueue,
    cards: CardCache,
    upscale_x2: bool,
    shader_library: crate::shader_library::ShaderLibrary,
    upscale_filter: UpscaleFilter,
    control_notice: Option<(String, Instant)>,
    library_viewport: LibraryViewport,
    library_restore_pending: Option<LibraryViewport>,
    game_viewport_active: bool,
    run_repaint_context: egui::Context,
    run_diagnostic: Option<(pocket_library::session_diagnostic::Diagnostic, bool)>,
    diagnostic_can_resume: bool,
    display_fullscreen: bool,
    startup_window: Option<bool>,
    fullscreen_window_size: Option<Vec2>,
    reconstruction: Option<std::sync::Arc<std::sync::Mutex<crate::reconstruction::Reconstruction>>>,
    screenshot: crate::screenshot::SharedScreenshot,
    recording: crate::recording::SharedRecording,
    library: Library,
    library_query: String,
    selected_game: Option<String>,
    deck_library_actions: Vec<String>,
    deck_scroll_selection: bool,
    library_columns: usize,
    deck_nav_repeat: Option<(String, Instant)>,
    library_tab: crate::deck_navigation::LibraryTab,
    information_game: Option<String>,
    game_menu: Option<(String, usize)>,
    game_menu_activate: bool,
    game_menu_parent: Option<(String, usize)>,
    controller_ui: crate::controller_ui::Navigation,
    recordings_gallery: crate::recordings_gallery::Gallery,
    rename_draft: Option<(String, String, bool)>,
    remove_game: Option<crate::remove_game::Prompt>,
    add_data: Option<DataPrompt>,
    data_game: Option<String>,
    library_busy: bool,
    restore_archive: Option<std::path::PathBuf>,
    #[cfg(feature = "unicorn")]
    sync_dialog_profile: Option<String>,
    #[cfg(feature = "unicorn")]
    sync_source: Option<std::path::PathBuf>,
    file_dialog: Option<crate::file_dialog::FileDialog>,
    pending_run: Option<(GameEntry, bool)>,
    snapshot_result: Option<PendingReply<String, u64>>,
    restoring_snapshot: bool,
    #[cfg(feature = "unicorn")]
    snapshot_preflight:
        Option<PendingReply<GameEntry, Option<pocket_session::snapshot::PreparedRestore>>>,
    snapshot_slot: Option<SnapshotSlotStatus>,
    screen: Screen,
    about_parent: Screen,
    runner: Runner,
    shared_gpu_context: Option<pocket_core::winceapi::gles::ExternalGpuContext>,
    run_thread: Option<std::thread::JoinHandle<()>>,
    events_rx: Receiver<UiEvent>,
    events_tx: Sender<UiEvent>,
    release_update: Option<pocket_library::updates::Update>,
    /// Live framebuffer updates streamed by [`Runner`] while a game
    /// is running. `Some` between [`Self::spawn_run`] and
    /// `UiEvent::RunFinished`; `None` otherwise.
    frame_rx: Option<crate::latest_frame::Receiver<FrameSnapshot>>,
    /// Channel for sending [`InputCommand`]s (taps / D-pad / stop)
    /// to the running emulator. Mirrors `frame_rx`.
    input_tx: Option<Sender<InputCommand>>,
    system_media: SystemMediaView,
    media_keys_down: [bool; 2],
    /// Which guest buttons are held right now, and by which input
    /// source, so we can fire the matching `WM_KEYUP` on release.
    held: HeldButtons,
    gamepad_rx: crate::gamepad::Monitor,
    pending_binding_commands: std::cell::RefCell<Vec<u16>>,
    center_tap: std::cell::RefCell<pocket_library::center_tap::CenterTap>,
    running_game: Option<RunningGame>,
    status: String,
    import_error: Option<String>,
    import_error_title: &'static str,
    game_id_popup: Option<String>,
    config_draft: Option<LauncherConfig>,
    game_settings_draft: Option<(String, GameSettings, Option<DisplayChoices>)>,
    launch_executable_choices: Option<(String, Vec<std::path::PathBuf>)>,
    executable_picker: crate::executable_picker::Picker,
    loading_logo: Option<egui::TextureHandle>,
    host_usage: Option<crate::host_usage::Monitor>,
    /// How far the presented frame is turned. Initialised from the
    /// running game's persisted [`RotationPref`] and editable live on
    /// the Run screen, where a change is written straight back to the
    /// game's settings so the next launch starts turned the same way.
    game_rotation: RotationPref,
    /// True while the current title is a Gizmondo game.
    running_is_gizmondo: bool,
    running_windows_ce: bool,
    direct_keyboard: bool,
    running_gizmondo_presentation_policy: u8,
    /// Guest button waiting for the user to press the host key that
    /// should drive it, while the keybinding editor is in "press a
    /// key" mode.
    input_gestures: pocket_library::input_gestures::GestureTracker,
    input_gesture_clock: Instant,
    input_controller: bool,
    bindings_visual: crate::bindings_visual::Editor,
    steering_axes: (i16, i16),
    running_controls_mode: ControlsMode,
    running_swap_button_groups: bool,
    running_smartphone_keypad: bool,
    running_simulated_tilt: bool,
    running_accelerometer_aim: bool,
    running_stylus_grid: pocket_library::stylus_grid::StylusGrid,
}

fn rotation_turns(rotation: RotationPref) -> u8 {
    match rotation {
        RotationPref::None => 0,
        RotationPref::Cw90 => 1,
        RotationPref::Half => 2,
        RotationPref::Ccw90 => 3,
    }
}
fn rotate_direction_button(button: GuestButton, turns: u8) -> GuestButton {
    let directions = [
        GuestButton::DpadUp,
        GuestButton::DpadRight,
        GuestButton::DpadDown,
        GuestButton::DpadLeft,
    ];
    directions
        .iter()
        .position(|b| *b == button)
        .map(|i| directions[(i + turns as usize) % 4])
        .unwrap_or(button)
}
// Desktop uses the Classic control banks. Remap only physical input paths;
// virtual buttons already carry the destination identity after their layout swap.
fn swapped_pocketpc_physical_vk(vk: u16, enabled: bool) -> u16 {
    if !enabled {
        return vk;
    }
    match vk {
        0x11 => 0xc4,
        0xc4 => 0x11, // A / P4
        0x20 => 0xc1,
        0xc1 => 0x20, // B / P1
        0x10 => 0xc2,
        0xc2 => 0x10, // C / P2
        0x0d => 0xc3,
        0xc3 => 0x0d, // Action / P3
        _ => vk,
    }
}

// Slider positions are UI-only. Keep the existing serialized limits and
// distinguish an inherited game setting from an explicit unlimited override.
fn frame_rate_slider(
    ui: &mut egui::Ui,
    selected: Option<pocket_library::FrameRateLimit>,
    inherited: Option<pocket_library::FrameRateLimit>,
) -> Option<pocket_library::FrameRateLimit> {
    use pocket_library::FrameRateLimit;
    let limits = FrameRateLimit::ALL;
    let offset = usize::from(inherited.is_some());
    let mut index = limits
        .iter()
        .position(|v| Some(*v) == selected)
        .map_or(0, |i| i + offset);
    let last = limits.len() - 1 + offset;
    crate::controller_ui::add_enabled(
        ui,
        true,
        egui::Slider::new(&mut index, 0..=last)
            .integer()
            .custom_formatter(move |value, _| {
                let step = value.round().clamp(0.0, last as f64) as usize;
                if let Some(global) = inherited.filter(|_| step == 0) {
                    format!("Emulator default ({})", global.label())
                } else {
                    limits[step - offset].label().to_owned()
                }
            }),
    );
    index.checked_sub(offset).map(|i| limits[i])
}

// Bank slots (left then right), followed by the three guest toolbar slots.
// Swap button identities, so labels and delivered keys move together.
fn pocketpc_virtual_buttons(smartphone: bool, swapped: bool) -> [(&'static str, GuestButton); 11] {
    use GuestButton::*;
    let buttons = if smartphone {
        [
            ("TAB", Soft1),
            ("P1", PocketPcApp1),
            ("Action", Action),
            ("P3", PocketPcApp3),
            ("P2", PocketPcApp2),
            ("ESC", Soft2),
            ("P4", PocketPcApp4),
            ("TURBO", Turbo),
            ("A", ButtonA),
            ("C", ButtonC),
            ("B", ButtonB),
        ]
    } else {
        [
            ("A", ButtonA),
            ("P2", PocketPcApp2),
            ("Action", Action),
            ("P1", PocketPcApp1),
            ("P4", PocketPcApp4),
            ("C", ButtonC),
            ("P3", PocketPcApp3),
            ("B", ButtonB),
            ("TAB", Soft1),
            ("ESC", Soft2),
            ("TURBO", Turbo),
        ]
    };
    buttons.map(|(label, guest)| {
        let (label, guest) = if swapped {
            match guest {
                ButtonA => ("P4", PocketPcApp4),
                ButtonB => ("P1", PocketPcApp1),
                ButtonC => ("P2", PocketPcApp2),
                Action => ("P3", PocketPcApp3),
                PocketPcApp1 => ("B", ButtonB),
                PocketPcApp2 => ("C", ButtonC),
                PocketPcApp3 => ("Action", Action),
                PocketPcApp4 => ("A", ButtonA),
                _ => (label, guest),
            }
        } else {
            (label, guest)
        };
        let label = if smartphone {
            pocket_library::smartphone_keypad::label(guest.vk()).unwrap_or(label)
        } else {
            label
        };
        (label, guest)
    })
}

fn rotate_direction_vk(vk: u16, turns: u8) -> u16 {
    let directions = [
        GuestButton::DpadUp,
        GuestButton::DpadRight,
        GuestButton::DpadDown,
        GuestButton::DpadLeft,
    ];
    directions
        .into_iter()
        .find(|b| b.vk() == vk)
        .map(|b| rotate_direction_button(b, turns).vk())
        .unwrap_or(vk)
}
pub(crate) fn rotation_transform(rotation: RotationPref) -> [f32; 6] {
    let [a, b, c, _] = rotation_uv(rotation);
    [a.x, a.y, b.x - a.x, b.y - a.y, c.x - a.x, c.y - a.y]
}

/// Texture corners for a rotated presentation, in
/// `[left-top, right-top, left-bottom, right-bottom]` order.
///
/// Turning the *presented* frame rather than the guest's own geometry
/// is what a landscape game that ships as a 240x320 portrait build
/// needs: it keeps rendering into the panel it was written for and the
/// user still sees it the right way up. See
/// [`pocket_library::RotationPref`].
fn rotation_uv(rotation: RotationPref) -> [Pos2; 4] {
    match rotation {
        RotationPref::None => [
            egui::pos2(0.0, 0.0),
            egui::pos2(1.0, 0.0),
            egui::pos2(0.0, 1.0),
            egui::pos2(1.0, 1.0),
        ],
        RotationPref::Cw90 => [
            egui::pos2(0.0, 1.0),
            egui::pos2(0.0, 0.0),
            egui::pos2(1.0, 1.0),
            egui::pos2(1.0, 0.0),
        ],
        RotationPref::Half => [
            egui::pos2(1.0, 1.0),
            egui::pos2(0.0, 1.0),
            egui::pos2(1.0, 0.0),
            egui::pos2(0.0, 0.0),
        ],
        RotationPref::Ccw90 => [
            egui::pos2(1.0, 0.0),
            egui::pos2(1.0, 1.0),
            egui::pos2(0.0, 0.0),
            egui::pos2(0.0, 1.0),
        ],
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

fn draw_gizmondo_sd(
    ui: &egui::Ui,
    area: Rect,
    title: &str,
    title_id: Option<&str>,
    artwork: Option<(egui::TextureId, Vec2)>,
) {
    let p = ui.painter();
    let h = (area.height() - 8.0).min(118.0);
    let w = h * 0.72;
    let r = Rect::from_center_size(area.center(), Vec2::new(w, h));
    let blue = Color32::from_rgb(24, 65, 151);
    let edge = Color32::from_rgb(14, 42, 105);

    // Front-facing SD silhouette. The clipped top-right corner is the only
    // decorative geometry; the game label itself stays deliberately plain.
    let cut = 13.0;
    let pts = vec![
        r.left_top(),
        Pos2::new(r.right() - cut, r.top()),
        r.right_top() + Vec2::new(0.0, cut),
        r.right_bottom(),
        r.left_bottom(),
    ];
    p.add(egui::Shape::convex_polygon(
        pts,
        blue,
        egui::Stroke::new(1.5_f32, edge),
    ));

    // Label fills the complete recessed rectangle: white from its very top
    // down to the black Gizmondo band. No invented cover artwork/background.
    let label = Rect::from_min_max(
        Pos2::new(r.left() + 8.0, r.top() + 16.0),
        Pos2::new(r.right() - 8.0, r.bottom() - 9.0),
    );
    p.rect_filled(label, 5.0, Color32::WHITE);
    p.rect_stroke(
        label,
        5.0,
        egui::Stroke::new(1.0_f32, Color32::from_gray(175)),
    );
    let band_h = 22.0;
    let band = Rect::from_min_max(
        Pos2::new(label.left(), label.bottom() - band_h),
        label.right_bottom(),
    );
    p.rect_filled(band, 0.0, Color32::from_rgb(18, 18, 20));
    p.text(
        band.center(),
        egui::Align2::CENTER_CENTER,
        "GIZMONDO",
        egui::FontId::proportional(12.0),
        Color32::WHITE,
    );

    let id = title_id.unwrap_or("");
    let content = Rect::from_min_max(label.left_top(), Pos2::new(label.right(), band.top()));
    if let Some((texture, image_size)) = artwork {
        // Preserve the BMP's proportions. Wide labels use the full available
        // width; unusually tall images are bounded by the label height too.
        let scale = (content.width() / image_size.x).min(content.height() / image_size.y);
        let image_rect = Rect::from_center_size(content.center(), image_size * scale);
        p.with_clip_rect(content).image(
            texture,
            image_rect,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            Color32::WHITE,
        );
        return;
    }
    let shown = if title.trim().is_empty() { id } else { title };
    let title_y = content.top() + content.height() * 0.38;
    // Keep the title strictly inside the white label. Multi-word titles use two
    // lines; single long words/IDs are scaled down instead of overflowing.
    let words: Vec<_> = shown.split_whitespace().collect();
    let (l1, l2) = if words.len() > 1 {
        let mid = (words.len() + 1) / 2;
        (words[..mid].join(" "), words[mid..].join(" "))
    } else {
        (shown.to_string(), String::new())
    };
    let longest = l1.chars().count().max(l2.chars().count());
    let title_font = match longest {
        0..=8 => 14.0,
        9..=10 => 11.0,
        11..=13 => 9.5,
        14..=16 => 8.5,
        _ => 7.5,
    };
    p.text(
        Pos2::new(content.center().x, title_y),
        egui::Align2::CENTER_CENTER,
        l1,
        egui::FontId::proportional(title_font),
        Color32::BLACK,
    );
    if !l2.is_empty() {
        p.text(
            Pos2::new(content.center().x, title_y + 16.0),
            egui::Align2::CENTER_CENTER,
            l2,
            egui::FontId::proportional(title_font),
            Color32::BLACK,
        );
    }
    if !id.is_empty() {
        p.text(
            Pos2::new(content.center().x, content.bottom() - 11.0),
            egui::Align2::CENTER_CENTER,
            id,
            egui::FontId::monospace(9.5),
            Color32::from_gray(45),
        );
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Screen {
    Library,
    Settings,
    GizmondoOptions,
    PocketPcOptions,
    InputSettings,
    ActSync,
    GameSettings,
    Shaders,
    About,
    Run,
}

impl Screen {
    fn is_platform(self) -> bool {
        matches!(self, Self::PocketPcOptions | Self::GizmondoOptions)
    }
}

#[derive(Debug)]
enum UiEvent {
    DataPrepared(Result<pocket_library::add_data::PreparedData, String>),
    DataFolders(FolderRequest, Result<Vec<String>, String>),
    DataFinished(Result<(String, Option<String>), String>),
    BackupFinished(Result<String, String>),
    GtshellDataImported(Result<usize, String>),
    GtshellCardImported(Result<std::path::PathBuf, String>),
    CabCleanupFinished(Result<String, String>),
    ColorsUnlocked(Result<String, String>),
    ReleaseAvailable(pocket_library::updates::Update),
    ImportFinished(Result<ImportedGames, String>),
    ImportPrepared(PreparedImport),
    DemoSplitFinished(String, Result<Vec<GameEntry>, String>),
    RunFinished(
        RunOutcome,
        Option<pocket_library::session_diagnostic::Diagnostic>,
    ),
}

pub use pocket_library::import_setup::ImportedGames;

/// Frontend draw completions, never guest submissions or queued uploads.
#[derive(Debug, Clone, Default)]
struct FrameStats {
    state: std::sync::Arc<
        std::sync::Mutex<(
            Option<u64>,
            pocket_core::kernel::framebuffer::PresentationStats,
        )>,
    >,
}
impl FrameStats {
    fn reset(&mut self) {
        *self = Self::default();
    }
    fn record_frame(&self, image_id: u64) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.0 != Some(image_id) {
            state.0 = Some(image_id);
            state.1.record_present();
        }
    }
    fn current_fps(&self) -> f32 {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .1
            .fps()
            .unwrap_or(0.0)
    }
}

/// CPU-owned capture data is detached from any UI share group.
pub(crate) fn filtered_snapshot_image(
    frame: &FrameSnapshot,
    factor: u32,
    filter: image::imageops::FilterType,
) -> Result<image::RgbaImage, String> {
    let frame = frame.cpu_only()?;
    let source = image::RgbaImage::from_raw(frame.texture_width, frame.texture_height, frame.rgba)
        .ok_or_else(|| "invalid RGBA framebuffer size".to_string())?;
    if factor == 1 {
        return Ok(source);
    }
    Ok(image::imageops::resize(
        &source,
        frame.texture_width * factor,
        frame.texture_height * factor,
        filter,
    ))
}
impl PocketLauncher {
    pub fn new(cc: &eframe::CreationContext<'_>, library: Library) -> Self {
        let mut visuals = egui::Visuals::dark();
        visuals.panel_fill = Color32::from_rgb(23, 25, 30);
        visuals.window_fill = Color32::from_rgb(41, 45, 54);
        visuals.widgets.noninteractive.bg_fill = Color32::from_rgb(37, 40, 48);
        visuals.widgets.inactive.bg_fill = Color32::from_rgb(41, 45, 54);
        visuals.widgets.hovered.bg_fill = Color32::from_rgb(65, 71, 82);
        visuals.selection.bg_fill = Color32::from_rgb(65, 71, 82);
        visuals.override_text_color = Some(Color32::from_rgb(230, 232, 237));
        cc.egui_ctx.set_visuals(visuals);
        let (tx, rx) = mpsc::channel();
        let profile = library.profile();
        let updates_tx = tx.clone();
        let updates_ctx = cc.egui_ctx.clone();
        std::thread::spawn(move || {
            use pocket_library::updates::{self, Platform};
            let platform = if cfg!(windows) {
                Platform::Windows
            } else {
                Platform::Linux
            };
            if let Some(update) = updates::check(env!("CARGO_PKG_VERSION"), platform) {
                let _ = updates_tx.send(UiEvent::ReleaseAvailable(update));
                updates_ctx.request_repaint();
            }
        });
        // CreationContext runs on the UI GL thread. The framework keeps its
        // context alive until on_exit, where we close this capability and join
        // the emulation worker before returning ownership to the framework.
        let shared_gpu_context = if SHARED_PRESENTATION_READY {
            cc.gl.as_ref().and_then(|_| unsafe {
                match pocket_core::winceapi::gles::ExternalGpuContext::capture_current(){
                    Ok(context)=>Some(context),
                    Err(error)=>{log::warn!("UI GPU sharing capability unavailable; using CPU presentation: {error}");None}
                }
            })
        } else {
            None
        };
        let runner = Runner::new(profile);
        runner.set_shared_context_source(shared_gpu_context.as_ref().map(|c| c.source()));
        runner.set_missing_api_logging(library.config().log_unimplemented_apis);
        let library_gizmondo = library
            .games()
            .iter()
            .any(|g| is_gizmondo_game(g, library.root()));
        Self {
            library,
            library_tab: if library_gizmondo {
                crate::deck_navigation::LibraryTab::Gizmondo
            } else {
                crate::deck_navigation::LibraryTab::PocketPc
            },
            information_game: None,
            game_menu: None,
            game_menu_activate: false,
            game_menu_parent: None,
            controller_ui: Default::default(),
            recordings_gallery: Default::default(),
            cards: CardCache::default(),
            imports: ImportQueue::default(),
            pad: Gamepads::default(),
            presentation: FramePresentation::default(),
            stylus: StylusInput::default(),
            grid: GridSession::default(),
            startup: StartupPrompts::default(),
            notifications: RuntimeNotices::default(),
            upscale_x2: false,
            shader_library: Default::default(),
            upscale_filter: UpscaleFilter::None,
            control_notice: None,
            library_viewport: LibraryViewport::capture(&cc.egui_ctx),
            library_restore_pending: None,
            game_viewport_active: false,
            run_repaint_context: cc.egui_ctx.clone(),
            run_diagnostic: None,
            diagnostic_can_resume: false,
            display_fullscreen: false,
            startup_window: None,
            fullscreen_window_size: None,
            reconstruction: cc.gl.as_ref().and_then(|gl| {
                match crate::reconstruction::Reconstruction::new(
                    gl,
                    shared_gpu_context.as_ref().map(|c| c.consumer()),
                    runner.shared_export_policy(),
                    SHARED_PRESENTATION_READY,
                ) {
                    Ok(renderer) => Some(std::sync::Arc::new(std::sync::Mutex::new(renderer))),
                    Err(error) => {
                        log::warn!("GPU reconstruction unavailable: {error}");
                        None
                    }
                }
            }),
            screenshot: Default::default(),
            recording: Default::default(),
            library_query: String::new(),
            selected_game: None,
            deck_library_actions: Vec::new(),
            deck_scroll_selection: false,
            library_columns: 1,
            deck_nav_repeat: None,
            rename_draft: None,
            remove_game: None,
            add_data: None,
            data_game: None,
            library_busy: false,
            restore_archive: None,
            #[cfg(feature = "unicorn")]
            sync_dialog_profile: None,
            #[cfg(feature = "unicorn")]
            sync_source: None,
            file_dialog: None,
            pending_run: None,
            snapshot_result: None,
            restoring_snapshot: false,
            #[cfg(feature = "unicorn")]
            snapshot_preflight: None,
            snapshot_slot: None,
            screen: Screen::Library,
            about_parent: Screen::Library,
            runner,
            shared_gpu_context,
            run_thread: None,
            events_rx: rx,
            events_tx: tx,
            release_update: None,
            frame_rx: None,
            input_tx: None,
            system_media: SystemMediaView::default(),
            media_keys_down: [false; 2],
            held: HeldButtons::default(),
            gamepad_rx: crate::gamepad::start(
                cc.egui_ctx.clone(),
                profile == pocket_library::LauncherProfile::SteamDeck,
            ),
            pending_binding_commands: Default::default(),
            center_tap: Default::default(),
            running_game: None,
            status: String::new(),
            import_error: None,
            import_error_title: "Import failed",
            game_id_popup: None,
            config_draft: None,
            game_settings_draft: None,
            launch_executable_choices: None,
            executable_picker: Default::default(),
            loading_logo: None,
            host_usage: None,
            game_rotation: RotationPref::None,
            running_is_gizmondo: false,
            running_windows_ce: false,
            direct_keyboard: false,
            running_gizmondo_presentation_policy: 1,
            input_gestures: Default::default(),
            input_gesture_clock: Instant::now(),
            input_controller: false,
            bindings_visual: Default::default(),
            steering_axes: (0, 0),
            running_controls_mode: ControlsMode::Normal,
            running_swap_button_groups: false,
            running_smartphone_keypad: false,
            running_simulated_tilt: false,
            running_accelerometer_aim: false,
            running_stylus_grid: Default::default(),
        }
    }

    fn release_prompt_ready(&self) -> bool {
        self.release_update.is_some()
            && self.screen == Screen::Library
            && !self.library_busy
            && self.startup.colors.is_none()
            && self.startup.shell.is_none()
            && self.imports.demo.is_none()
            && self.imports.pending.is_none()
            && self.rename_draft.is_none()
            && self.pending_run.is_none()
    }

    fn ui_release_update(&mut self, ctx: &egui::Context) -> bool {
        if !self.release_prompt_ready() {
            return false;
        }
        self.deck_nav_repeat = None;
        self.deck_library_actions.clear();
        let update = self.release_update.as_ref().unwrap();
        let mut download = ctx.input(|i| i.key_pressed(egui::Key::Enter));
        let mut dismiss = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(50.0);
                ui.heading("PocketHLE-Reborn update available");
                ui.label(format!(
                    "Installed: {}   Available: {}",
                    env!("CARGO_PKG_VERSION"),
                    update.version
                ));
                ui.add_space(12.0);
                download |= crate::controller_ui::button(
                    ui,
                    crate::controller_labels::text(ctx, "Download (Enter / {South})"),
                )
                .clicked();
                dismiss |= crate::controller_ui::button(
                    ui,
                    crate::controller_labels::text(ctx, "Later (Escape / {East})"),
                )
                .clicked();
            });
        });
        if download {
            ctx.open_url(egui::OpenUrl::new_tab(&update.url));
        }
        if download || dismiss {
            self.release_update = None;
            self.deck_library_actions.clear();
        }
        true
    }

    fn drain_events(&mut self, ctx: &egui::Context) {
        self.install_frame_waker(ctx);
        while let Ok(event) = self.events_rx.try_recv() {
            self.handle_worker_event(ctx, event);
        }
        // Finish the old session and process snapshot replies before replacing
        // its channels. Read the preview only after the queued launch.
        self.poll_snapshot_replies(ctx);
        self.start_queued_game();
        self.poll_session_output(ctx);
    }

    fn handle_worker_event(&mut self, ctx: &egui::Context, event: UiEvent) {
        match event {
            UiEvent::DataFolders(request, result) => self.receive_folders(request, result),
            UiEvent::DataPrepared(result) => self.receive_prepared_data(result),
            UiEvent::DataFinished(result) => self.finish_data_update(result),
            UiEvent::CabCleanupFinished(result) => self.finish_cab_cleanup(result),
            UiEvent::GtshellDataImported(result) => self.finish_shell_data(result),
            UiEvent::GtshellCardImported(result) => self.finish_shell_card(result),
            UiEvent::BackupFinished(result) => self.finish_backup(result),
            UiEvent::ColorsUnlocked(result) => self.finish_colors_unlock(result),
            UiEvent::ReleaseAvailable(update) => self.release_update = Some(update),
            UiEvent::ImportPrepared(pending) => self.request_import_confirmation(ctx, pending),
            UiEvent::ImportFinished(Ok(games)) => self.finish_import(games),
            UiEvent::ImportFinished(Err(error)) => self.fail_import(error),
            UiEvent::DemoSplitFinished(id, result) => self.finish_demo_split(id, result),
            UiEvent::RunFinished(outcome, diagnostic) => self.finish_run(ctx, outcome, diagnostic),
        }
    }

    fn upload_frame_texture(&mut self, ctx: &egui::Context, frame: &FrameSnapshot) {
        if self
            .presentation
            .snapshot
            .as_ref()
            .map(|old| (old.width, old.height, old.texture_width, old.texture_height))
            != Some((
                frame.width,
                frame.height,
                frame.texture_width,
                frame.texture_height,
            ))
        {
            if self
                .presentation
                .snapshot
                .as_ref()
                .is_some_and(|old| (old.width, old.height) != (frame.width, frame.height))
            {
                self.release_all_keys();
            }
        }
        if frame.text_input
            && !self
                .presentation
                .snapshot
                .as_ref()
                .is_some_and(|f| f.text_input)
        {
            self.release_all_keys();
        }
        // Keep native pixels for input coordinates and rebuilding filtered images.
        self.presentation.snapshot = Some(frame.clone());
        self.refresh_frame_texture(ctx, frame);
    }

    fn filtered_frame_image(
        &self,
        frame: &FrameSnapshot,
        factor: u32,
    ) -> Result<image::RgbaImage, String> {
        filtered_snapshot_image(frame, factor, self.upscale_filter.image_filter())
    }

    fn refresh_frame_texture(&mut self, ctx: &egui::Context, frame: &FrameSnapshot) {
        let smooth_scale = !matches!(
            self.upscale_filter,
            UpscaleFilter::None | UpscaleFilter::Nearest
        );
        if let Some(renderer) = self.reconstruction.as_ref() {
            renderer
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .queue(frame, self.upscale_filter.gpu_filter());
        }
        if self.reconstruction.is_some() {
            if self.presentation.texture.is_none() {
                self.presentation.texture = Some(ctx.load_texture(
                    "pockethle-frame-ready",
                    egui::ColorImage::new([1, 1], Color32::BLACK),
                    egui::TextureOptions::NEAREST,
                ));
            }
            return;
        }
        let gpu_scale = self.reconstruction.is_some();
        let factor = if smooth_scale && !gpu_scale { 2 } else { 1 };
        let source = match self.filtered_frame_image(frame, factor) {
            Ok(source) => source,
            Err(error) => {
                log::warn!("{error}");
                return;
            }
        };
        let img = egui::ColorImage::from_rgba_unmultiplied(
            [source.width() as usize, source.height() as usize],
            source.as_raw(),
        );
        let options = if smooth_scale && self.upscale_filter != UpscaleFilter::Nearest {
            egui::TextureOptions::LINEAR
        } else {
            egui::TextureOptions::NEAREST
        };
        if let Some(tex) = self.presentation.texture.as_mut() {
            tex.set(img, options);
        } else {
            self.presentation.texture = Some(ctx.load_texture("pockethle-fb", img, options));
        }
        self.presentation.uploaded_image_id = Some(frame.image_id);
    }

    fn pocketpc_panel_size(frame: &FrameSnapshot, rotation: RotationPref) -> [u32; 2] {
        if rotation.is_quarter_turn() {
            [frame.height, frame.width]
        } else {
            [frame.width, frame.height]
        }
    }

    fn capture_title(&self) -> &str {
        self.running_game
            .as_ref()
            .map_or("PocketHLE-Reborn", |game| game.display_name.as_str())
    }

    fn screenshot_path(&self) -> Result<std::path::PathBuf, String> {
        let dir = self.library.root().join("screenshots");
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("could not create {}: {e}", dir.display()))?;

        let game = self.capture_title();
        let safe_name: String = game
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let millis = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|e| format!("system clock error: {e}"))?
            .as_millis();
        let path = dir.join(format!("{safe_name}_{millis}.png"));

        Ok(path)
    }

    fn toggle_recording(&mut self) {
        let mut recording = self.recording.lock().unwrap_or_else(|e| e.into_inner());
        if recording.active() {
            recording.stop();
            if let Some(tx) = &self.input_tx {
                let _ = tx.send(InputCommand::RecordAudio(None));
            }
            self.status = "Saving video…".into();
            return;
        }
        if self.screen != Screen::Run || self.presentation.snapshot.is_none() {
            return;
        }
        recording.set_gizmondo(self.running_is_gizmondo);
        let directory = self.library.root().join("recordings");
        let result = std::fs::create_dir_all(&directory)
            .map_err(|e| e.to_string())
            .and_then(|_| {
                let game: String = self
                    .capture_title()
                    .chars()
                    .map(|c| {
                        if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                            c
                        } else {
                            '_'
                        }
                    })
                    .collect();
                let stamp = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_err(|e| e.to_string())?
                    .as_millis();
                recording.start(
                    directory.join(format!(
                        "{game}_{stamp}.{}",
                        if self.library.config().recording_format == "avi" {
                            "avi"
                        } else {
                            "mp4"
                        }
                    )),
                    &self.library.config().recording_quality,
                    self.library.config().recording_format != "avi",
                )
            });
        match result {
            Ok(audio) => {
                recording.set_gizmondo(self.running_is_gizmondo);
                recording.set_touch_steering_enabled(self.touch_steering_enabled());
                for vk in self.held.physical_keys() {
                    if !matches!(
                        *vk,
                        pocket_library::center_tap::COMMAND
                            | pocket_library::keybindings::ROTATION_COMMAND
                            | pocket_library::keybindings::SCREENSHOT_COMMAND
                            | pocket_library::keybindings::STYLUS_CLICK_COMMAND
                            | pocket_library::keybindings::SAVE_SNAPSHOT_COMMAND
                            | pocket_library::keybindings::TOGGLE_SHADER_COMMAND
                            | pocket_library::keybindings::LOAD_SNAPSHOT_COMMAND
                    ) {
                        recording.observe(InputEvent::KeyDown { vk: *vk });
                    }
                }
                recording.observe(InputEvent::TouchSteeringPosition {
                    x: self.steering_axes.0,
                    y: self.steering_axes.1,
                });
                if let Some(tx) = &self.input_tx {
                    if tx.send(InputCommand::RecordAudio(Some(audio))).is_err() {
                        recording.stop();
                        self.status = "Video failed: game is no longer running".into();
                        return;
                    }
                }
                self.status = "Recording video (F11 to stop)".into();
            }
            Err(e) => self.status = format!("Video failed: {e}"),
        }
    }

    fn capture_screenshot(&mut self) {
        if self.screen != Screen::Run || self.presentation.snapshot.is_none() {
            self.status = "Screenshot failed: return to a visible game first.".into();
            return;
        }
        let mut capture = self.screenshot.lock().unwrap_or_else(|e| e.into_inner());
        if capture.busy {
            self.status = "Screenshot is already in progress.".into();
            return;
        }
        match self.screenshot_path() {
            Ok(path) => {
                capture.pending = Some(path);
                capture.busy = true;
                self.status = "Capturing filtered game screen…".into();
            }
            Err(e) => self.status = format!("Screenshot failed: {e}"),
        }
    }

    fn reload_library(&mut self) {
        match Library::open_with_profile(self.library.root(), self.library.profile()) {
            Ok(lib) => {
                self.library = lib;
                self.snapshot_slot = None;
                self.cards.clear_analysis();
            }
            Err(e) => self.status = format!("Could not reload library: {e}"),
        }
    }

    fn toolbar_game(&self) -> Option<&GameEntry> {
        toolbar_game_id(self.running_game.as_ref(), self.selected_game.as_deref())
            .and_then(|id| self.library.get(id))
    }

    fn ui_top_bar(&mut self, ui: &mut egui::Ui) {
        use crate::toolbar_ui::{Action, State};
        let selected = match self.screen {
            Screen::Library => Some(Action::Library),
            Screen::Settings => Some(Action::Emulator),
            Screen::Shaders => Some(Action::Shaders),
            Screen::GameSettings => Some(Action::Game),
            Screen::PocketPcOptions | Screen::GizmondoOptions => Some(Action::Platforms),
            Screen::About => Some(Action::About),
            Screen::InputSettings => Some(Action::Input),
            Screen::ActSync => Some(Action::ActSync),
            Screen::Run => None,
        };
        let (recording, encoding) = {
            let r = self.recording.lock().unwrap_or_else(|e| e.into_inner());
            (r.active(), r.busy())
        };
        let snapshot_game = self.toolbar_game();
        let has_game = snapshot_game.is_some();
        if self.snapshot_slot.as_ref().map(|slot| &slot.game_id)
            != snapshot_game.map(|game| &game.id)
        {
            self.snapshot_slot = snapshot_game.map(|game| {
                let path = pocket_library::snapshot_slot::path_for(self.library.root(), game);
                let timestamp = pocket_library::snapshot_slot::timestamp(&path)
                    .ok()
                    .flatten();
                SnapshotSlotStatus {
                    game_id: game.id.clone(),
                    timestamp,
                }
            });
        }
        let timestamp = self
            .snapshot_slot
            .as_ref()
            .and_then(|slot| slot.timestamp)
            .map(pocket_library::snapshot_slot::format_timestamp);
        let state = State {
            selected,
            resume: self.running_game.is_some() && self.screen != Screen::Run,
            import: !self.library_busy && self.file_dialog.is_none(),
            backup: !self.library_busy && self.running_game.is_none() && self.pending_run.is_none(),
            game: has_game,
            frame: self.presentation.snapshot.is_some(),
            capture: self.screen == Screen::Run && self.presentation.snapshot.is_some(),
            recording,
            encoding,
            upscale: self.upscale_x2,
            snapshot: self.can_save_game_snapshot(),
            restore_snapshot: !self.snapshot_operation_busy()
                && cfg!(feature = "unicorn")
                && has_game,
            snapshot_timestamp: timestamp.as_deref(),
            fullscreen: ui.ctx().input(|i| i.viewport().fullscreen.unwrap_or(false)),
            filter: self.upscale_filter.toolbar_label(),
            filter_help: self.upscale_filter.label(),
            rotation: self.game_rotation.degrees(),
        };
        let output = crate::toolbar_ui::show(ui, &state);
        if let Some(action) = output.action {
            self.handle_toolbar_action(ui.ctx(), action);
        }
    }

    fn handle_toolbar_action(&mut self, ctx: &egui::Context, action: crate::toolbar_ui::Action) {
        use crate::toolbar_ui::Action;
        match action {
            Action::Library => self.return_to_library(ctx),
            Action::Import => self.spawn_import_dialog(),
            Action::Backup => self.spawn_backup_dialog(false),
            Action::Restore => self.spawn_backup_dialog(true),
            Action::Resume => {
                self.release_all_keys();
                self.screen = Screen::Run;
            }
            Action::Shaders => {
                self.release_all_keys();
                self.game_settings_draft = None;
                self.shader_library.refresh(self.library.root());
                let game = self.toolbar_game();
                if !self.shader_library.return_from_highlight
                    || self.shader_library.draft.as_ref().map(|d| &d.id) != game.map(|g| &g.id)
                {
                    self.shader_library.draft =
                        game.map(|g| crate::shader_library::Draft::new(g, self.library.root()));
                }
                self.shader_library.return_from_highlight = false;
                self.screen = Screen::Shaders;
            }
            Action::Game => {
                if let Some(game) = self.toolbar_game().cloned() {
                    self.release_all_keys();
                    self.game_settings_draft = Some((game.id, game.settings, None));
                    self.screen = Screen::GameSettings;
                }
            }
            Action::ActSync => {
                self.release_all_keys();
                self.screen = Screen::ActSync;
            }
            Action::Platforms if self.screen.is_platform() => {}
            Action::Emulator | Action::Input | Action::Platforms => {
                self.release_all_keys();
                self.config_draft = Some(self.settings_draft());
                self.screen = match action {
                    Action::Emulator => Screen::Settings,
                    Action::Platforms => {
                        if self.library_tab == crate::deck_navigation::LibraryTab::Gizmondo {
                            Screen::GizmondoOptions
                        } else {
                            Screen::PocketPcOptions
                        }
                    }
                    _ => {
                        self.bindings_visual.clear_live();
                        Screen::InputSettings
                    }
                };
            }
            Action::About => {
                if self.screen != Screen::About {
                    self.about_parent = self.screen;
                }
                self.release_all_keys();
                self.screen = Screen::About;
            }
            Action::Upscale => {
                self.release_all_keys();
                self.upscale_x2 = !self.upscale_x2;
            }
            Action::Filter => self.cycle_deck_upscale_filter(ctx, true),
            Action::Rotation => self.cycle_rotation(ctx),
            Action::Fullscreen => {
                let full = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
                self.set_fullscreen(ctx, !full);
            }
            Action::Screenshot => self.capture_screenshot(),
            Action::Recording => self.toggle_recording(),
            Action::SaveSnapshot => self.save_game_snapshot(),
            Action::RestoreSnapshot => self.restore_game_snapshot(),
        }
        // Display actions keep tuning live. Leaving play cancels only the temporary effect.
        if self.screen != Screen::Run && self.shader_library.tuner.take().is_some() {
            self.restore_saved_shader();
        }
        ctx.request_repaint();
    }

    fn show_snapshot_error(&mut self, restore: bool, error: String) {
        self.release_all_keys();
        self.controller_ui.stop_repeat();
        self.diagnostic_can_resume = self.screen == Screen::Run && self.input_tx.is_some();
        self.run_diagnostic = Some((
            pocket_library::session_diagnostic::snapshot_failure(
                restore,
                error,
                self.presentation.status.clone().unwrap_or_default(),
            ),
            false,
        ));
    }
    fn snapshot_operation_busy(&self) -> bool {
        #[cfg(feature = "unicorn")]
        if self.runner.dock.active() {
            return true;
        }
        self.snapshot_in_progress()
    }

    fn snapshot_in_progress(&self) -> bool {
        #[cfg(feature = "unicorn")]
        if self.snapshot_preflight.is_some() {
            return true;
        }
        self.snapshot_result.is_some() || self.pending_run.is_some() || self.restoring_snapshot
    }
    fn can_save_game_snapshot(&self) -> bool {
        cfg!(feature = "unicorn")
            && self.presentation.snapshot.is_some()
            && !self.snapshot_operation_busy()
            && self.running_entry().is_some()
    }
    fn save_game_snapshot(&mut self) {
        #[cfg(feature = "unicorn")]
        if self.can_save_game_snapshot() {
            let (Some(input), Some(game)) = (&self.input_tx, &self.running_game) else {
                return;
            };
            let (reply, result) = mpsc::channel();
            if input.send(InputCommand::SaveSnapshot(reply)).is_ok() {
                self.snapshot_result = Some(PendingReply::new(game.id.clone(), result));
                self.status = "Saving snapshot…".into();
            }
        }
    }
    fn restore_game_snapshot(&mut self) {
        #[cfg(feature = "unicorn")]
        {
            if self.snapshot_operation_busy() {
                return;
            }
            let Some(game) = self.toolbar_game().cloned() else {
                return;
            };
            let context = pocket_session::LaunchContext {
                library: self.library.root().to_path_buf(),
                card: game.gizmondo_storage_card_root(self.library.root()),
                game: game.clone(),
                config: self.library.config().clone(),
            };
            match pocket_session::snapshot::prepare_async(context) {
                Ok(receiver) => {
                    self.snapshot_preflight = Some(PendingReply::new(game, receiver));
                    self.status = "Checking snapshot…".into();
                }
                Err(error) => self.show_snapshot_error(true, error),
            }
        }
    }

    fn close_about(&mut self) {
        self.screen = if self.about_parent == Screen::Run && self.running_game.is_none() {
            Screen::Library
        } else {
            self.about_parent
        };
    }

    fn ui_about(&mut self, ui: &mut egui::Ui) {
        crate::controller_ui::page_scope(ui, "about_page", |ui| {
            ScrollArea::vertical().show(ui, |ui| {
                ui.heading(format!("PocketHLE-Reborn v{}", env!("CARGO_PKG_VERSION")));
                crate::controller_ui::hyperlink_to(
                    ui,
                    "PocketHLE-Reborn fork — guizmox",
                    pocket_library::updates::REPOSITORY_URL,
                );
                crate::controller_ui::hyperlink_to(
                    ui,
                    "Original PocketHLE project — j92580498-max",
                    "https://github.com/j92580498-max/PocketHLE",
                );
                crate::controller_ui::hyperlink_to(
                    ui,
                    "Former repository of the Reborn fork",
                    "https://github.com/guizmox/PocketHLE",
                );
                crate::controller_ui::hyperlink_to(
                    ui,
                    "GTShell support + WinCE initial implementation — Katamaran21",
                    "https://github.com/Katamaran21/PocketHLE-GTShell",
                );
                ui.label("Windows and Linux share this desktop frontend.");
                ui.separator();
                ui.strong("Thanks");
                egui::Grid::new("about_thanks")
                    .num_columns(2)
                    .show(ui, |ui| {
                        for row in pocket_library::SPECIAL_THANKS.chunks(2) {
                            for &name in row {
                                ui.label(name);
                            }
                            ui.end_row();
                        }
                    });
                ui.separator();
                if crate::controller_ui::button(ui, "Back").clicked() {
                    self.close_about();
                }
                crate::controller_ui::scroll_focus(ui);
            });
        });
    }

    fn return_to_library(&mut self, ctx: &egui::Context) {
        if self.shader_library.tuner.take().is_some() {
            self.shader_library.draft = None;
        }
        self.run_diagnostic = None;
        self.grid.preview = false;
        self.grid.live = false;
        self.grid.launch_id = None;
        self.stylus.editor = None;
        self.grid.chords = [false; 6];
        self.remove_game = None;
        self.add_data = None;
        self.data_game = None;
        self.deck_library_actions.clear();
        self.pending_run = None;
        self.restoring_snapshot = false;
        #[cfg(feature = "unicorn")]
        {
            self.snapshot_preflight = None;
            self.runner.cancel_prepared_restore();
        }
        self.release_all_keys();
        if let Some(tx) = self.input_tx.as_ref() {
            let _ = tx.send(InputCommand::Stop);
        }
        self.upscale_x2 = false;
        self.fullscreen_window_size = None;
        self.library_restore_pending = Some(self.library_viewport);
        self.game_viewport_active = false;
        self.screen = Screen::Library;
        ctx.request_repaint();
    }
    const SHOW_GLOBAL_DEVICE_IDENTITY: bool = false;

    fn settings_draft(&mut self) -> LauncherConfig {
        if !Self::SHOW_GLOBAL_DEVICE_IDENTITY {
            return self.library.config().clone();
        }
        let mut draft = self.library.config().clone();
        for (file, platform) in [
            ("registry-pocketpc.json", &mut draft.device_platform_id),
            ("registry-gizmondo.json", &mut draft.gizmondo_platform_id),
        ] {
            if platform.is_empty() {
                let mut registry = pocket_core::kernel::registry::Registry::default();
                let result = registry
                    .configure_persistence(&self.library.root().join(file))
                    .map_err(|e| e.to_string())
                    .and_then(|_| {
                        pocket_core::kernel::device_identity::DeviceIdentity::load_or_create(
                            &mut registry,
                        )
                    });
                match result {
                    Ok(id) => {
                        *platform =
                            pocket_core::kernel::device_identity::DeviceIdentity::hex(&id.platform)
                    }
                    Err(e) => self.status = format!("Cannot load device identity: {e}"),
                }
            }
        }
        draft
    }

    fn ui_library(&mut self, ui: &mut egui::Ui) {
        // Catalogue changes are applied outside the grid. Keep indices for this
        // frame and copy a full entry only for a visible card or a launch.
        let mut wince = Vec::new();
        let mut gizmondo = Vec::new();
        let mut pocketpc = Vec::new();
        for index in 0..self.library.games().len() {
            if self.library.games()[index].is_windows_ce() {
                wince.push(index);
            } else if self
                .cards
                .metadata(&self.library.games()[index], self.library.root())
                .0
            {
                gizmondo.push(index);
            } else {
                pocketpc.push(index);
            }
        }
        let previous_tab = self.library_tab;
        ui.horizontal(|ui| {
            crate::controller_ui::selectable_value(
                ui,
                &mut self.library_tab,
                crate::deck_navigation::LibraryTab::Gizmondo,
                format!("Gizmondo ({})", gizmondo.len()),
            );
            crate::controller_ui::selectable_value(
                ui,
                &mut self.library_tab,
                crate::deck_navigation::LibraryTab::PocketPc,
                format!("PocketPC ({})", pocketpc.len()),
            );
            crate::controller_ui::selectable_value(
                ui,
                &mut self.library_tab,
                crate::deck_navigation::LibraryTab::WindowsCe,
                format!("Windows CE ({})", wince.len()),
            );
            crate::controller_ui::selectable_value(
                ui,
                &mut self.library_tab,
                crate::deck_navigation::LibraryTab::Recordings,
                "Recordings",
            );
        });
        if self.library_tab != previous_tab {
            self.game_menu = None;
            self.game_menu_parent = None;
            self.deck_nav_repeat = None;
            ui.memory_mut(|m| m.close_popup());
        }
        ui.separator();
        if self.library_tab == crate::deck_navigation::LibraryTab::Recordings {
            let actions = std::mem::take(&mut self.deck_library_actions);
            self.recordings_gallery
                .show(ui, self.library.root(), actions);
            return;
        }
        let mut games = if self.library_tab == crate::deck_navigation::LibraryTab::Gizmondo {
            gizmondo
        } else if self.library_tab == crate::deck_navigation::LibraryTab::WindowsCe {
            wince
        } else {
            pocketpc
        };
        let total = games.len();
        ui.horizontal(|ui| {
            ui.heading("Library");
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
        if !self.pad.devices.is_empty() {
            ui.label(
                crate::controller_labels::text(ui.ctx(), "D-pad / stick: select • {South}: play • Shoulders / triggers: tabs • {North}: game options"),
            );
        }
        if games.is_empty() {
            self.deck_library_actions.clear();
            self.selected_game = None;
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
                if crate::controller_ui::button(ui, "Import .CAB / .ZIP / .RAR / .VHD...").clicked()
                {
                    self.spawn_import_dialog();
                }
            });
            return;
        }

        if self
            .selected_game
            .as_ref()
            .is_none_or(|id| !games.iter().any(|&i| &self.library.games()[i].id == id))
        {
            self.selected_game = games.first().map(|&i| self.library.games()[i].id.clone());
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
                        "East" | "North" => {
                            self.game_menu = None;
                            ui.memory_mut(|m| m.close_popup());
                            self.deck_nav_repeat = None;
                        }
                        direction => {
                            if let Some(next) = crate::deck_navigation::menu_index(
                                *selection,
                                direction,
                                GAME_MENU_LABELS.len()
                                    - usize::from(
                                        self.library_tab
                                            == crate::deck_navigation::LibraryTab::Gizmondo,
                                    ),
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
                if control == "North" {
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

    fn ui_game_information(&mut self, ctx: &egui::Context) {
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
            .show(ctx, |ui| self.ui_game_details(ui, &game));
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
                    if ui
                        .add_sized(
                            [110.0, 34.0],
                            egui::Button::new(RichText::new("▶  PLAY").strong()),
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
                detail_section(ui, "IDENTITY", &analysis.identity);
                detail_section(ui, "EXECUTABLE", &analysis.executable);
                detail_section(ui, "DEPENDENCIES", &analysis.dependencies);
                detail_section(ui, "DISPLAY & GRAPHICS", &analysis.graphics);
                if !analysis.hardware.is_empty() {
                    detail_section(ui, "HARDWARE", &analysis.hardware);
                }
                if !analysis.game_data.is_empty() {
                    detail_section(ui, "GAME DATA", &analysis.game_data);
                }
                if !analysis.languages.is_empty() {
                    detail_section(ui, "LANGUAGES", &analysis.languages);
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

    fn ui_active_sync(&mut self, ui: &mut egui::Ui) {
        ui.heading("ActSync");
        #[cfg(feature = "unicorn")]
        {
            use crate::controller_ui::add_enabled;
            use pocket_core::activesync::Command;
            ui.label(
                "F4 connects and syncs. Raw file transfers create new files only (16 MiB max).",
            );
            if self.snapshot_in_progress() {
                ui.label("Snapshot in progress");
                return;
            }
            use crate::file_dialog::{FileDialog, Purpose};
            let mut cmd = None;
            let mut dialog = None;
            let state = self.runner.dock.status();
            let ready = state.connected && !state.busy;
            if state.connected {
                let partner = state
                    .partner
                    .map(|id| format!(" · Partnership {id:08X}"))
                    .unwrap_or_default();
                ui.label(format!(
                    "Connected · {}{partner}",
                    state.profile.as_deref().unwrap_or("Windows CE")
                ));
            }
            ui.horizontal_wrapped(|ui| {
                let mut action = |enabled, label| {
                    crate::controller_ui::add_enabled(ui, enabled, egui::Button::new(label))
                        .clicked()
                };
                if action(
                    !state.connected && !state.busy && state.profile.is_some(),
                    "Enable ActSync",
                ) {
                    cmd = Some(Command::Enable);
                }
                if action(ready, "Disconnect") {
                    cmd = Some(Command::Disable);
                }
                if action(ready, "Send Files") {
                    dialog = Some(Purpose::SendSource);
                }
                if action(ready, "Receive Files") {
                    dialog = Some(Purpose::ReceiveSource);
                }
            });
            ui.separator();
            egui::Grid::new("sync_counts").striped(true).show(ui, |ui| {
                ui.strong("Collection");
                ui.strong("Library");
                ui.strong("Device");
                ui.end_row();
                for (i, label) in ["Contacts", "Calendar", "Tasks", "Inbox"]
                    .iter()
                    .enumerate()
                {
                    ui.label(*label);
                    for value in [state.counts.local.map(|n| n[i]), state.counts.remote[i]] {
                        ui.label(value.map_or_else(|| "—".into(), |n| n.to_string()));
                    }
                    ui.end_row();
                }
            });
            let last_sync = state
                .counts
                .last_sync_ms
                .map(pocket_library::snapshot_slot::format_timestamp)
                .unwrap_or_else(|| {
                    if state.counts.local.is_some() {
                        "Never"
                    } else {
                        "—"
                    }
                    .into()
                });
            ui.label(format!("Last successful sync: {last_sync}"));
            ui.label("Export .zip for the full library or .vcf, .ics, .eml or .mail for individual collections.");
            let available = state.profile.is_some() && !state.busy;
            ui.horizontal_wrapped(|ui| {
                if add_enabled(ui, available, egui::Button::new("Import to library")).clicked() {
                    dialog = Some(Purpose::SyncImport);
                }
                if add_enabled(ui, available, egui::Button::new("Export library")).clicked() {
                    dialog = Some(Purpose::SyncExport);
                }
                if crate::controller_ui::add_enabled(ui, ready, egui::Button::new("Sync now"))
                    .clicked()
                {
                    cmd = Some(Command::Sync);
                }
            });
            if let Some(purpose) = dialog {
                self.sync_dialog_profile = state.profile;
                self.sync_source = None;
                if purpose == Purpose::ReceiveSource {
                    self.controller_ui.stop_repeat();
                    self.file_dialog = Some(FileDialog::device(
                        purpose,
                        self.runner.dock.clone(),
                        String::new(),
                    ));
                } else {
                    let name = if purpose == Purpose::SyncExport {
                        "library.zip"
                    } else {
                        ""
                    };
                    self.open_file_dialog(purpose, None, name.into());
                }
            }
            ui.label(self.runner.dock.update(cmd));
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(200));
        }
        #[cfg(not(feature = "unicorn"))]
        ui.label("Requires Unicorn.");
    }

    fn ui_graphics_settings(ui: &mut egui::Ui, draft: &mut LauncherConfig) {
        ui.add_space(10.0);
        ui.separator();
        ui.heading("Graphics");
        egui::Grid::new("emulator_graphics").num_columns(2).spacing(Vec2::new(12.0, 8.0)).show(ui, |ui| {
                ui.label("GPU rendering");
                crate::controller_ui::checkbox(ui, &mut draft.gpu_renderer, "").on_hover_text("Host OpenGL for OpenGL ES 1.x. Takes effect the next time a game launches.");
                ui.end_row();
                #[cfg(windows)]
                if !crate::gamepad_host::is_wine() {
                    ui.label("Graphics adapter");
                    ui.vertical(|ui| {
                        for name in crate::host_gpu::adapters() { ui.label(name); }
                        if crate::controller_ui::button(ui, "Choose GPU in Windows…").clicked() {
                            crate::host_gpu::open_settings();
                        }
                        ui.add(egui::Label::new("Select this PocketHLE-Reborn executable in Windows Graphics settings, choose a GPU, then restart PocketHLE-Reborn. By default, PocketHLE-Reborn lets the system choose the GPU.").wrap(true));
                    });
                    ui.end_row();
                }
                let (mut scale, mut all_resolutions) = draft.gles_resolution_selection();
                ui.label("OpenGL ES internal resolution (host OpenGL)");
                ui.vertical(|ui| {
                    let scales = [(1, "Native"), (2, "2×"), (3, "3×"), (4, "4×")];
                    let selected = scales[usize::from(scale) - 1].1;
                    crate::controller_ui::ComboBox::from_id_source("gles_internal_resolution")
                        .selected_text(selected)
                        .show_ui(ui, |ui| {
                            for (value, label) in scales {
                                crate::controller_ui::selectable_value(ui, &mut scale, value, label);
                            }
                        });
                    crate::controller_ui::add_enabled(
                        ui,
                        scale > 1,
                        egui::Checkbox::new(&mut all_resolutions, "Apply to all resolutions, including sizes other than 320×240"),
                    ).on_hover_text("When unchecked, only 320×240 and 240×320 are scaled. Applies the next time a game launches.");
                });
                ui.end_row();
                draft.set_gles_resolution_selection(scale, all_resolutions);
                ui.label("VSync (PC / Steam Deck)");
                crate::controller_ui::checkbox(ui, &mut draft.desktop_vsync, "Synchronize with the display");
                ui.end_row();
                ui.label("");
                ui.add(egui::Label::new("Limits window presentation to the display refresh rate and prevents tearing. Restart PocketHLE-Reborn after changing this setting.").wrap(true));
                ui.end_row();
                ui.label("Frame rate limit");
                draft.frame_rate_limit = frame_rate_slider(ui, Some(draft.frame_rate_limit), None).unwrap_or_default();
                ui.end_row();
                ui.label("");
                ui.add(egui::Label::new("Default maximum game FPS. Games can inherit this limit or choose another value, including Unlimited. Applies next launch.").wrap(true));
                ui.end_row();





        });
    }
    fn ui_recording_settings(ui: &mut egui::Ui, draft: &mut LauncherConfig) {
        ui.add_space(10.0);
        ui.separator();
        ui.heading("Video Recording");
        egui::Grid::new("emulator_recording")
            .num_columns(2)
            .spacing(Vec2::new(12.0, 8.0))
            .show(ui, |ui| {
                ui.label("Recording format");
                crate::controller_ui::ComboBox::from_id_source("recording_format")
                    .selected_text(if draft.recording_format == "avi" {
                        "AVI (MJPEG + PCM)"
                    } else {
                        "MP4 (H.264 + AAC)"
                    })
                    .show_ui(ui, |ui| {
                        crate::controller_ui::selectable_value(
                            ui,
                            &mut draft.recording_format,
                            "avi".into(),
                            "AVI (MJPEG + PCM)",
                        );
                        ui.add_enabled_ui(
                            pocket_core::winceapi::recording_encoder::available(),
                            |ui| {
                                crate::controller_ui::selectable_value(
                                    ui,
                                    &mut draft.recording_format,
                                    "mp4".into(),
                                    "MP4 (H.264 + AAC)",
                                );
                            },
                        );
                    });
                if !pocket_core::winceapi::recording_encoder::available() {
                    ui.label(format!(
                        "MP4 unavailable: {}",
                        pocket_core::winceapi::recording_encoder::unavailable_reason()
                    ));
                }
                ui.end_row();
                ui.label("Recording quality / frame rate");
                let selected = crate::recording::PRESETS
                    .iter()
                    .find(|(value, _)| *value == draft.recording_quality.as_str())
                    .map(|(_, label)| *label)
                    .unwrap_or("Medium — 30 FPS");
                crate::controller_ui::ComboBox::from_id_source("recording_quality")
                    .selected_text(selected)
                    .show_ui(ui, |ui| {
                        for (value, label) in crate::recording::PRESETS {
                            crate::controller_ui::selectable_value(
                                ui,
                                &mut draft.recording_quality,
                                value.into(),
                                label,
                            );
                        }
                    });
                ui.end_row();
            });
    }
    fn ui_misc_settings(&mut self, ui: &mut egui::Ui, draft: &mut LauncherConfig) {
        let library_root = self.library.root().display().to_string();
        ui.add_space(10.0);
        ui.separator();
        ui.heading("Misc");
        egui::Grid::new("emulator_misc").num_columns(2).spacing(Vec2::new(12.0, 8.0)).show(ui, |ui| {
                ui.label("Show FPS on game screen").on_hover_text("Shows a small counter of rendered frames on the game screen. Applies on the next launch.");
                crate::controller_ui::checkbox(ui, &mut draft.show_fps, "");
                ui.end_row();
                ui.label("Show IPS on game screen")
                    .on_hover_text("Shows changed images per second at the top right. Applies on next launch. Uses CPU pixel readback for OpenGL ES.");
                crate::controller_ui::checkbox(ui, &mut draft.show_ips, "");
                ui.end_row();
                ui.label("Show CPU/GPU/RAM usage")
                    .on_hover_text("Shows PocketHLE-Reborn CPU and resident RAM usage plus system GPU load at the top left. GPU shows N/A when unavailable. Applies on next launch.");
                crate::controller_ui::checkbox(ui, &mut draft.show_cpu_gpu, "");
                ui.end_row();
                ui.label("Experimental VFP fast mode")
                    .on_hover_text("Applies on next launch. Can produce incorrect ARM floating-point results or flags.");
                crate::controller_ui::checkbox(ui, &mut draft.experimental_vfp, "");
                ui.end_row();
                ui.label("Library root");
                const SHOW_CAB_CLEANUP: bool = false;
                let cleanup_available = !self.library_busy
                    && self.running_game.is_none()
                    && self.pending_run.is_none();
                let cleanup_clicked = ui.vertical(|ui| {
                    ui.label(library_root);
                    SHOW_CAB_CLEANUP && ui.add_enabled_ui(cleanup_available, |ui| {
                        crate::controller_ui::button(ui, "Clean up CAB install files")
                            .on_hover_text("Move verified duplicate CAB files to a backup folder in the library.")
                            .clicked()
                    }).inner
                }).inner;
                if cleanup_clicked {
                    self.library_busy = true;
                    self.status = "Checking CAB install files…".into();
                    let root = self.library.root().to_path_buf();
                    let tx = self.events_tx.clone();
                    let ctx = ui.ctx().clone();
                    std::thread::spawn(move || {
                        let result = pocket_library::cab_cleanup::run(&root)
                            .map_err(|error| error.to_string());
                        let _ = tx.send(UiEvent::CabCleanupFinished(result));
                        ctx.request_repaint();
                    });
                }
                ui.end_row();
        });
    }
    fn ui_diagnostics_settings(ui: &mut egui::Ui, draft: &mut LauncherConfig) {
        ui.add_space(10.0);
        ui.separator();
        ui.heading("Diagnostics");
        egui::Grid::new("emulator_diagnostics")
            .num_columns(2)
            .spacing(Vec2::new(12.0, 8.0))
            .show(ui, |ui| {
                ui.label("Verbosity (0..3)");
                let slider = ui.add(egui::Slider::new(&mut draft.verbosity, 0..=3));
                crate::controller_ui::track_focus(ui, &slider);
                ui.end_row();
            });
        ui.add_space(12.0);
    }
    fn ui_settings(&mut self, ui: &mut egui::Ui) {
        let Some(mut draft) = self.config_draft.take() else {
            return;
        };
        let mut save_clicked = false;
        let mut cancel_clicked = false;
        let input = self.screen == Screen::InputSettings;
        if input {
            ui.horizontal(|ui| {
                ui.heading("Input");
                ui.add_enabled_ui(!self.bindings_visual.quick_active(), |ui| {
                    for (controller, label) in [(false, "Keyboard"), (true, "Controller")] {
                        if crate::controller_ui::selectable_value(
                            ui,
                            &mut self.input_controller,
                            controller,
                            label,
                        )
                        .changed()
                        {
                            self.bindings_visual.clear_live();
                        }
                    }
                });
            });
        } else if self.screen.is_platform() {
            ui.horizontal(|ui| {
                ui.heading("Platforms");
                for (page, label) in [
                    (Screen::PocketPcOptions, "PocketPC"),
                    (Screen::GizmondoOptions, "Gizmondo"),
                ] {
                    crate::controller_ui::selectable_value(ui, &mut self.screen, page, label);
                }
            });
        }
        let gizmondo = self.screen == Screen::GizmondoOptions;
        let pocketpc = self.screen == Screen::PocketPcOptions;
        let scroll_id = if input {
            if self.input_controller {
                "controller_scroll"
            } else {
                "keyboard_scroll"
            }
        } else if gizmondo {
            "gizmondo_options_scroll"
        } else if pocketpc {
            "pocketpc_options_scroll"
        } else {
            "emulator_options_scroll"
        };
        ScrollArea::vertical().id_source(scroll_id).auto_shrink([false,false]).show(ui,|ui| {
        if self.screen == Screen::Settings {
            ui.heading("Emulator Options");
        }
        if input { self.ui_keybindings(ui, &mut draft);save_clicked |= self.bindings_visual.take_quick_save(); } else {
        if gizmondo {
        crate::controller_ui::checkbox(ui, &mut draft.gps_enabled, "GPS / host location (GPS1)")
            .on_hover_text("Allow games to read the host location service where available.");
        crate::controller_ui::checkbox(ui, &mut draft.telephony_enabled, "Telephony (PAL1)")
            .on_hover_text("Use SIM and radio status from the host. SMS sends require confirmation. Takes effect on the next launch.");
        crate::controller_ui::checkbox(ui, &mut draft.gprs_enabled, "GPRS/data")
            .on_hover_text("Use the PC Internet connection for the Gizmondo data connection. Takes effect on the next launch.");
        crate::controller_ui::checkbox(ui, &mut draft.bluetooth_enabled, "Bluetooth hardware (Classic / RFCOMM)");
        crate::controller_ui::checkbox(ui, &mut draft.camera_enabled, "Camera hardware (CAM1)")
            .on_hover_text("Allow games to use the first Windows webcam. Takes effect on the next launch.");
        } else if pocketpc {
        egui::Grid::new("pocketpc_options_grid").num_columns(2).show(ui, |ui| {
                ui.label("PocketPC");
                ui.label("Global device profile (all PocketPC games)");
                ui.end_row();
                ui.label("Processor profile");
                crate::controller_ui::ComboBox::from_id_source("pocketpc_processor")
                    .selected_text(match draft.pocketpc_processor.as_str() {
                        "pxa255"=>"Intel PXA255", "sa1110"=>"StrongARM SA-1110", "arm"=>"Generic ARM", _=>"Intel PXA270 (Dell Axim X51v)",
                    }).show_ui(ui, |ui| {
                        for (id,label) in [("pxa270","Intel PXA270 (Dell Axim X51v)"),("pxa255","Intel PXA255"),("sa1110","StrongARM SA-1110"),("arm","Generic ARM")] {
                            crate::controller_ui::selectable_value(ui,&mut draft.pocketpc_processor,id.to_owned(),label);
                        }
                    });
                ui.end_row();
                ui.label("");
                ui.add(egui::Label::new("Identity reported to ARM PocketPC games. Applies next launch without changing CPU speed or backend. MIPS games retain MIPS identity.").wrap(true));
                ui.end_row();
                ui.label("Tilt input (accelerometer)");
                crate::controller_ui::ComboBox::from_id_source("pocketpc_tilt_input")
                    .selected_text(draft.pocketpc_tilt_input.label())
                    .show_ui(ui, |ui| {
                        for mode in TiltInput::ALL {
                            crate::controller_ui::selectable_value(ui, &mut draft.pocketpc_tilt_input, mode, mode.label());
                        }
                    })
                    .response
                    .on_hover_text("Default for PocketPC games. Simulated tilt uses direction buttons or the left stick. Applies on the next launch.");
                ui.end_row();
        });
        } else {
Self::ui_graphics_settings(ui,&mut draft);
Self::ui_recording_settings(ui,&mut draft);
self.ui_misc_settings(ui,&mut draft);
Self::ui_diagnostics_settings(ui,&mut draft);
        }

        if Self::SHOW_GLOBAL_DEVICE_IDENTITY && self.screen.is_platform() {
        ui.separator();
        ui.label("Device identity");
        ui.label(if gizmondo { "Used instead of the WinCE identity for Gizmondo titles." } else { "Used by WinCE applications outside the Gizmondo profile." });
        ui.label(if gizmondo { "Device name (Preset ID)" } else { "Device name (Preset ID — ASCII)" });
        match draft.preset_text(gizmondo) {
            Ok(mut text) => {
                if crate::controller_ui::text_edit(ui, &mut text, "").changed() {
                    if let Err(e) = draft.set_preset_text(gizmondo, &text) { self.status = e; }
                }
            }
            Err(e) => { ui.colored_label(Color32::RED, e); }
        }
        let platform = if gizmondo { &mut draft.gizmondo_platform_id } else { &mut draft.device_platform_id };
        ui.label("Console identifier (Platform ID — hexadecimal)");
        crate::controller_ui::text_edit(ui, platform, "");
        ui.label("Device names are encoded automatically. Changes apply at the next launch.");
        }

        }
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            if crate::controller_ui::button(ui, "Save").clicked() {
                save_clicked = true;
            }
            if crate::controller_ui::button(ui, "Cancel").clicked() {
                cancel_clicked = true;
            }
        });
        crate::controller_ui::scroll_focus(ui);
        });
        if save_clicked && Self::SHOW_GLOBAL_DEVICE_IDENTITY && self.screen.is_platform() {
            if draft
                .preset_text(gizmondo)
                .map(|s| s.is_empty())
                .unwrap_or(false)
            {
                self.status = "Enter a device name".into();
                self.config_draft = Some(draft);
                return;
            }

            let (preset, platform) = if gizmondo {
                (&draft.gizmondo_preset_id, &draft.gizmondo_platform_id)
            } else {
                (&draft.device_preset_id, &draft.device_platform_id)
            };
            if let Err(e) =
                pocket_core::kernel::device_identity::DeviceIdentity::from_hex(preset, platform)
            {
                self.status = e;
                self.config_draft = Some(draft);
                return;
            }
        }
        if save_clicked {
            self.release_all_keys();
            let previous = std::mem::replace(self.library.config_mut(), draft);
            if let Err(e) = self.library.save_config() {
                *self.library.config_mut() = previous;
                self.status = format!("Could not save settings: {e}");
            } else {
                self.runner
                    .set_missing_api_logging(self.library.config().log_unimplemented_apis);
                self.status = "Settings saved.".to_string();
            }
            self.screen = if self.running_game.is_some() {
                Screen::Run
            } else {
                Screen::Library
            };
        } else if cancel_clicked {
            self.grid.preview = false;
            self.stylus.editor = None;
            self.screen = if self.running_game.is_some() {
                Screen::Run
            } else {
                Screen::Library
            };
        } else {
            self.config_draft = Some(draft);
        }
    }

    /// One input-first assistant; the device picture and summary only inspect
    /// bindings. Changes are persisted by Save or the assistant's Save and finish.
    fn ui_keybindings(&mut self, ui: &mut egui::Ui, draft: &mut LauncherConfig) {
        self.bindings_visual.profile(ui);
        self.bindings_visual
            .quick_assign(ui, draft, self.input_controller);
        if self.bindings_visual.quick_active() {
            ui.set_enabled(false);
        }
        let controller = self.input_controller;
        if controller {
            ui.separator();
            ui.heading("Controller");
            ui.label("Connect your controller by USB or pair it in the operating system's Bluetooth settings.");
            if let Some(error) = &self.pad.error {
                ui.colored_label(
                    Color32::LIGHT_RED,
                    format!("Controller input unavailable: {error}"),
                );
            }
            if self.pad.devices.is_empty() {
                ui.label("No controller detected.");
            } else {
                let old = self.pad.selected;
                crate::controller_ui::ComboBox::from_id_source("selected_controller")
                    .selected_text(
                        self.pad
                            .devices
                            .iter()
                            .find(|(id, _)| Some(*id) == old)
                            .map(|(_, name)| name.as_str())
                            .unwrap_or("Controller"),
                    )
                    .show_ui(ui, |ui| {
                        for (id, name) in &self.pad.devices {
                            crate::controller_ui::selectable_value(
                                ui,
                                &mut self.pad.selected,
                                Some(*id),
                                name,
                            );
                        }
                    });
                if old != self.pad.selected {
                    if let Some(device) = self.pad.selected {
                        crate::controller_labels::activate(ui.ctx(), device);
                    }
                    self.bindings_visual.clear_live();
                    self.deck_nav_repeat = None;
                    self.pad.menu_press = None;
                    self.pad.view_press = None;
                    let keys: Vec<_> = self.pad.held.keys().cloned().collect();
                    for key in keys {
                        self.release_gamepad_control(&key);
                    }
                }
            }
            if !ui.ctx().input(|i| i.viewport().focused.unwrap_or(true)) {
                ui.colored_label(
                    Color32::YELLOW,
                    "Window inactive: controller assignment is paused.",
                );
            }
        }
        self.bindings_visual.show(ui, draft, controller);
        if crate::controller_ui::button(
            ui,
            if controller {
                "Reset controller defaults"
            } else {
                "Reset keys to defaults"
            },
        )
        .clicked()
        {
            let marker = if controller {
                ":controller:"
            } else {
                ":keyboard:"
            };
            draft
                .short_press_bindings
                .retain(|key, _| !key.contains(marker));
            draft
                .long_press_bindings
                .retain(|key, _| !key.contains(marker));
            if controller {
                draft.gamepad_bindings = pocket_library::keybindings::steam_deck_gamepad_bindings();
                draft.gamepad_fullscreen = Some("Select".into());
            } else {
                draft.keybindings = pocket_library::KeyBindings::default();
            }
        }
        if controller {
            egui::CollapsingHeader::new("Controller shortcuts").show(ui, |ui| {
                ui.colored_label(
                    crate::bindings_visual::PURPLE,
                    "View tap: fullscreen · Menu tap: next filter",
                );
                ui.colored_label(
                    crate::bindings_visual::LONG_PRESS,
                    "View hold: return to library · Menu hold: recording",
                );
                ui.label("Library shoulders / triggers: previous / next catalogue tab");
            });
        }
        if !self.bindings_visual.is_gizmondo() {
            ui.separator();
            ui.heading("Stylus");
            if controller {
                ui.label("Double-click R3 to switch stylus mode. Stick: automatic drags, single click unused. Pointer: move the cursor, single click to tap. Right stick and R3 are reserved.");
            } else {
                ui.label("Stylus click / mode: P by default. Double-press to switch mode; single press taps in Pointer mode. Reassign this key and stylus directions with Assign an input. Current stylus keys cannot be used in per-game grids.");
            }
            let slider = ui.add(
                egui::Slider::new(&mut draft.stylus_stick.speed, 30..=1200)
                    .text("Stylus speed (pixels)"),
            );
            crate::controller_ui::track_focus(ui, &slider);
        }
    }
    fn ui_game_settings(&mut self, ui: &mut egui::Ui) {
        let Some((id, mut draft, mut display)) = self.game_settings_draft.take() else {
            return;
        };
        let game = self.library.get(&id);
        let display_name = game
            .map(|g| g.display_name.clone())
            .unwrap_or_else(|| id.clone());
        let is_gizmondo = game.is_some_and(|game| is_gizmondo_game(game, self.library.root()));
        let is_windows_ce = game.is_some_and(GameEntry::is_windows_ce);
        let mut save_clicked = false;
        let mut cancel_clicked = false;
        ui.heading(format!("Settings: {display_name}"));

        self.game_controls_grid(ui, &mut draft, is_gizmondo, is_windows_ce);
        self.game_graphics_grid(
            ui,
            &id,
            &mut draft,
            &mut display,
            is_gizmondo,
            is_windows_ce,
        );
        ui.add_space(10.0);
        ui.separator();

        if !is_gizmondo {
            Self::game_identity_grid(ui, &mut draft, is_windows_ce);
        }

        // Satellite libraries are not a setting — they are a fact about
        // what got imported. Showing them here is how a user confirms
        // that picking `solitare.exe` also brought `pegcards.dll` in,
        // without having to go digging in the library directory.
        let companions: Vec<String> = self
            .library
            .get(&id)
            .map(pocket_library::analysis::support_libraries)
            .unwrap_or_default();
        if !companions.is_empty() {
            ui.add_space(8.0);
            ui.label(format!("Support libraries: {}", companions.join(", ")));
        }

        ui.add_space(12.0);
        ui.horizontal(|ui| {
            if crate::controller_ui::button(ui, "Save").clicked() {
                save_clicked = true;
            }
            if crate::controller_ui::button(ui, "Cancel").clicked() {
                cancel_clicked = true;
            }
        });
        if self.grid.launch_confirmation {
            let mut open = true;
            let mut start = false;
            egui::Window::new("Configure Grid").open(&mut open).collapsible(false)
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO).show(ui.ctx(), |ui| {
                    crate::controller_ui::page_scope(ui, "grid_launch", |ui| {
                        ui.label("L1 + R1 cycles grid sizes. L2 + R2 toggles editing. L3 + R3 clears the selected assignment. You can also use the controls below the game screen.");
                        if crate::controller_ui::button(ui, "Start the game and configure the touch grid").clicked() {
                            start = true;
                        }
                        if crate::controller_ui::button(ui, "Cancel").clicked() {
                            self.grid.launch_confirmation = false;
                        }
                    });
                });
            self.grid.launch_confirmation &= open;
            if start {
                self.grid.launch_confirmation = false;
                match self.library.update_settings(&id, draft.clone()) {
                    Ok(()) => {
                        if let Some(game) = self.library.get(&id).cloned() {
                            self.grid.launch_id = Some(game.id.clone());
                            self.spawn_run(&game);
                        }
                    }
                    Err(error) => {
                        self.status = format!("Could not save application settings: {error}");
                        self.game_settings_draft = Some((id, draft, display));
                    }
                }
                return;
            }
        }
        if save_clicked {
            self.save_game_options(id, draft, display);
        } else if cancel_clicked {
            self.stylus.editor = None;
            self.screen = if self.running_game.is_some() {
                Screen::Run
            } else {
                Screen::Library
            };
        } else {
            self.game_settings_draft = Some((id, draft, display));
        }
    }

    fn game_controls_grid(
        &mut self,
        ui: &mut egui::Ui,
        draft: &mut GameSettings,
        is_gizmondo: bool,
        is_windows_ce: bool,
    ) {
        ui.add_space(8.0);
        ui.separator();
        ui.heading("Controls");
        egui::Grid::new("game_settings_controls")
            .num_columns(2)
            .spacing(Vec2::new(12.0, 8.0))
            .show(ui, |ui| {
                let mut direct = !is_gizmondo && draft.effective_direct_keyboard(is_windows_ce);
                if !is_gizmondo {
                    // Keep the saved stylus profile when switching to Direct Keyboard.
                    let saved = if is_windows_ce { ControlsMode::Normal } else { draft.controls_mode() };
                    let previous = (!direct).then_some(saved);
                    let mut selected = previous;
                    ui.label("Control mode");
                    crate::controller_ui::ComboBox::from_id_source("ppc_controls_mode")
                        .selected_text(selected.map_or("Direct Keyboard", ControlsMode::label))
                        .show_ui(ui, |ui| {
                            for mode in ControlsMode::ALL {
                                if !is_windows_ce || mode == ControlsMode::Normal {
                                    crate::controller_ui::selectable_value(ui, &mut selected, Some(mode), mode.label());
                                }
                            }
                            crate::controller_ui::selectable_value(ui, &mut selected, None, "Direct Keyboard");
                        });
                    ui.end_row();
                    if selected != previous {
                        direct = selected.is_none();
                        draft.direct_keyboard_input = (direct != is_windows_ce).then_some(direct);
                        if let Some(mode) = selected {
                            draft.set_controls_mode(mode);
                        }
                    }
                    if direct {
                        ui.label("");
                        ui.vertical(|ui| {
                            ui.set_max_width(380.0);
                            ui.add(egui::Label::new("Send physical keys directly to the guest. Only the orange system buttons stay visible. Host shortcuts remain reserved. Disabled settings are kept for other modes.").wrap(true));
                            ui.label(RichText::new("Applies at the next launch.").small().color(Color32::GRAY));
                        });
                        ui.end_row();
                    }
                }
                if direct && is_windows_ce {
                    ui.set_enabled(false);
                }
                ui.label("D-pad dead zone");
                crate::controller_ui::ComboBox::from_id_source("game_dpad_deadzone")
                    .selected_text(draft.dpad_deadzone.label())
                    .show_ui(ui, |ui| {
                        for value in DpadDeadzone::ALL {
                            crate::controller_ui::selectable_value(ui, &mut draft.dpad_deadzone, value, value.label());
                        }
                    });
                ui.end_row();
                if direct {
                    ui.set_enabled(false);
                }
                if !is_gizmondo {
                    ui.label("Tilt input (accelerometer)");
                    ui.add_enabled_ui(!draft.accelerometer_arrows.enabled(), |ui| {
                crate::controller_ui::ComboBox::from_id_source("game_pocketpc_tilt_input")
                    .selected_text(draft.pocketpc_tilt_input.map_or("Emulator Default", TiltInput::label))
                    .show_ui(ui, |ui| {
                        crate::controller_ui::selectable_value(ui, &mut draft.pocketpc_tilt_input, None, "Emulator Default");
                        for mode in TiltInput::ALL {
                            crate::controller_ui::selectable_value(ui, &mut draft.pocketpc_tilt_input, Some(mode), mode.label());
                        }
                    })
                    .response
                    .on_hover_text("Simulated tilt uses direction buttons or the left stick. Applies on the next launch.");
                });
                    ui.end_row();
                } else {
                    ui.label("Tilt input (accelerometer)");
                    ui.add_enabled_ui(!draft.accelerometer_arrows.enabled(), |ui| {
                        ui.label("Use physical accelerometer");
                    });
                    ui.end_row();
                }
                ui.label(if is_gizmondo {
                    "Accelerometer → arrows"
                } else {
                    "Accelerometer mapping"
                });
                let mut sensitivity = pocket_library::AccelerometerArrows::ALL
                    .iter()
                    .position(|mode| *mode == draft.accelerometer_arrows)
                    .unwrap_or(0) as u8;
                crate::controller_ui::add_enabled(ui, true, egui::Slider::new(&mut sensitivity, 0..=3).integer().custom_formatter(|value, _| pocket_library::AccelerometerArrows::ALL[value.round().clamp(0.0, 3.0) as usize].label().to_owned()))
                .on_hover_text("Use a real SDL3 device or gamepad accelerometer. Hold it comfortably at launch to set neutral. Tilt input is disabled while this mode is active. Applies on the next launch.");
                draft.accelerometer_arrows = pocket_library::AccelerometerArrows::ALL[sensitivity as usize];
                ui.end_row();
                if !is_gizmondo {
                    ui.label("Accelerometer output");
                    ui.add_enabled_ui(draft.accelerometer_arrows.enabled(), |ui| {
                    crate::controller_ui::ComboBox::from_id_source("accelerometer_output").selected_text(draft.accelerometer_output.label()).show_ui(ui, |ui| {
                        for mode in [pocket_library::AccelerometerOutput::Arrows, pocket_library::AccelerometerOutput::Stick] { crate::controller_ui::selectable_value(ui, &mut draft.accelerometer_output, mode, mode.label()); }
                    });
                }).response.on_hover_text("Stick adjusts aiming through the existing relative-aim controls; it does not activate the visible pointer or touch-grid assignments. Applies on the next launch.");
                    ui.end_row();
                }
                if !is_gizmondo {
                    ui.label("Smartphone keypad mapping");
                    crate::controller_ui::checkbox(ui, &mut draft.pocketpc_phone_softkeys, "Enabled")
                        .on_hover_text("Left: F1 / 1 above Enter / 7. Right: 3 / F2 above 9 / 5. Toolbar: * / 0 / #. Screen, D-pad, stick and slot sizes stay unchanged. Map Tab/Esc/Turbo to F1/F2/5, P1–P4 to 1/3/7/9, A/B/C to */#/0; Action remains Enter. Applies after the action/P swap to keyboard, gamepad and on-screen controls. Grid-bound inputs remain touches; use Normal control mode for phone-game arrows. Restart the game to apply.");
                    ui.end_row();
                    ui.label("Swap action / P buttons");
                    crate::controller_ui::checkbox(ui, &mut draft.pocketpc_swap_button_groups, "Enabled")
                        .on_hover_text("Exchange A/B/C/Action with P1–P4 on the on-screen controls. Also swaps configured keyboard and gamepad inputs. Applies on the next launch.");
                    ui.end_row();
                    if !direct {
                        let mode = if is_windows_ce { ControlsMode::Normal } else { draft.controls_mode() };
                        ui.label("");
                        ui.vertical(|ui|{
                            ui.set_max_width(380.0);
                            ui.add(egui::Label::new(mode.description()).wrap(true));
                            ui.label(RichText::new("Follows screen rotation. Applies at the next game launch.").small().color(Color32::GRAY));
                            match mode {
                                ControlsMode::Grid => {
                                    ui.horizontal(|ui| {
                                        if crate::controller_ui::button(ui, "Configure Grid").clicked() {
                                            self.grid.launch_confirmation = true;
                                        }
                                        if crate::controller_ui::button(ui, "View Grid").clicked() {
                                            self.grid.preview = true;
                                        }
                                    });
                                }
                                ControlsMode::Zones => {
                                    if crate::controller_ui::button(ui, "Test controls…").clicked() {
                                        let (width, height) = draft.screen.size();
                                        let portrait = (height > width) ^ draft.rotation.is_quarter_turn();
                                        self.controller_ui.stop_repeat();
                                        self.stylus.editor = Some(StylusEditor::new(true, portrait));
                                    }
                                }
                                ControlsMode::Normal => {}
                            }
                        });
                        ui.end_row();
                    }
                }
            });
    }
    fn game_graphics_grid(
        &self,
        ui: &mut egui::Ui,
        id: &str,
        draft: &mut GameSettings,
        display: &mut Option<DisplayChoices>,
        is_gizmondo: bool,
        is_windows_ce: bool,
    ) {
        ui.add_space(10.0);
        ui.separator();
        ui.heading("Graphics");
        egui::Grid::new("game_settings_graphics")
            .num_columns(2)
            .spacing(Vec2::new(12.0, 8.0))
            .show(ui, |ui| {
                if is_gizmondo {
                    ui.label("90° Screen Rotation");
                    let mut enabled = draft.screen == ScreenPref::Qvga;
                    if crate::controller_ui::checkbox(ui, &mut enabled, "Clockwise")
                        .on_hover_text("Use a 240×320 framebuffer for portrait homebrew. Controls stay in place. Restart the game to apply.")
                        .changed()
                    {
                        draft.screen = if enabled { ScreenPref::Qvga } else { ScreenPref::Portrait };
                        draft.rotation = RotationPref::None;
                    }
                    ui.end_row();
                } else {
                    if let Some(game) = self.library.get(id).filter(|_| !is_windows_ce) {
                        let choices = display.get_or_insert_with(|| DisplayChoices::for_game(game, self.library.root()));
                        compatibility_display(ui, *choices, &mut draft.screen);
                        ui.end_row();
                    } else {
                        ui.label("Screen");
                        crate::controller_ui::ComboBox::from_id_source("game_screen")
                            .selected_text(draft.screen.label())
                            .show_ui(ui, |ui| {
                                for pref in ScreenPref::ALL {
                                    crate::controller_ui::selectable_value(ui, &mut draft.screen, pref, pref.label());
                                }
                            });
                        ui.end_row();
                    }

                    ui.label("");
                    ui.vertical(|ui| {
                        ui.set_max_width(380.0);
                        ui.add(egui::Label::new("Screen size reported to the game. Choose the size the game was designed for; this does not rotate the picture. Restart the game to apply.").wrap(true));
                    });
                    ui.end_row();
                }

                ui.label("Frame rate limit");
                draft.frame_rate_limit = frame_rate_slider(ui, draft.frame_rate_limit, Some(self.library.config().frame_rate_limit));
                ui.end_row();
                ui.label("");
                ui.vertical(|ui| {
                    ui.set_max_width(380.0);
                    ui.add(egui::Label::new("Maximum game FPS, or Unlimited. Emulator default inherits the global limit. Restart the game to apply.").wrap(true))
                        .on_hover_text("Caps completed GDI, GAPI, DirectDraw and OpenGL ES presentations, not video recording FPS. Intermediate updates may be coalesced. A cap does not speed up a slow game.");
                });
                ui.end_row();
                let graphics = display.as_ref().map(|choices| choices.graphics).unwrap_or_default();
                let show_gles = !is_gizmondo && (is_windows_ce || graphics.gles);
                if show_gles {
                    ui.label("GPU compatibility profile");
                    crate::controller_ui::ComboBox::from_id_source("game_gpu_compatibility_profile")
                        .selected_text(draft.gpu_compatibility_profile.label())
                        .show_ui(ui, |ui| {
                            for profile in pocket_library::gpu_profile::GpuCompatibilityProfile::ALL {
                                crate::controller_ui::selectable_value(ui, &mut draft.gpu_compatibility_profile, profile, profile.label());
                            }
                        }).response.on_hover_text("Choose the GPU targeted by this game. Generic OpenGL ES 2.0 uses the host GPU for OpenGL ES 2.0.");
                    ui.end_row();
                }
                if !is_gizmondo && (is_windows_ce || graphics.gapi) {
                    ui.label("GAPI display compatibility");
                    crate::controller_ui::ComboBox::from_id_source("pocketpc_gapi_layout")
                        .selected_text(if draft.pocketpc_gapi_columns { "Rotated LCD columns" } else { "Linear scanlines (default)" })
                        .show_ui(ui, |ui| {
                            crate::controller_ui::selectable_value(ui, &mut draft.pocketpc_gapi_columns, false, "Linear scanlines (default)");
                            crate::controller_ui::selectable_value(ui, &mut draft.pocketpc_gapi_columns, true, "Rotated LCD columns");
                        }).response.on_hover_text("Use Rotated LCD columns if the image or text wraps around the screen or appears shifted. Restart the game to apply.");
                    ui.end_row();
                }
                if show_gles {
                    use pocket_library::EglSurfaceFormat::{Auto, Rgb565Only, Rgba8888Only};
                    let formats = [
                        (Auto, "Auto"),
                        (Rgb565Only, "RGB565 only"),
                        (Rgba8888Only, "RGBA8888 only"),
                    ];
                    let label = formats
                        .iter()
                        .find(|(format, _)| *format == draft.egl_surface_format)
                        .map_or("Auto", |(_, label)| *label);
                    ui.label("OpenGL ES surface format");
                    crate::controller_ui::ComboBox::from_id_source("egl_surface_format")
                        .selected_text(label)
                        .show_ui(ui, |ui| {
                            for (format, label) in formats {
                                crate::controller_ui::selectable_value(
                                    ui, &mut draft.egl_surface_format, format, label,
                                );
                            }
                        })
                        .response
                        .on_hover_text("Controls the formats offered to OpenGL ES 1.x games. Restart the game to apply.");
                    ui.end_row();
                }
            });
    }
    fn game_identity_grid(ui: &mut egui::Ui, draft: &mut GameSettings, is_windows_ce: bool) {
        fn row(ui: &mut egui::Ui, label: &str, value: &mut String, hint: &str) {
            ui.label(label);
            crate::controller_ui::text_edit(ui, value, hint);
            ui.end_row();
        }
        ui.add_space(10.0);
        ui.separator();
        ui.heading("Device Identity");
        egui::Grid::new("game_settings_identity")
                .num_columns(2)
                .spacing(Vec2::new(12.0, 8.0))
                .show(ui, |ui| {
                    if is_windows_ce {
                        ui.label("Windows CE profile");
                        crate::controller_ui::ComboBox::from_id_source("game_ce_profile")
                            .selected_text(draft.windows_ce.map_or("Choose a profile", |p| p.label()))
                            .show_ui(ui, |ui| {
                                for profile in pocket_library::windows_ce::Profile::ALL {
                                    crate::controller_ui::selectable_value(
                                        ui,
                                        &mut draft.windows_ce,
                                        Some(profile),
                                        profile.label(),
                                    );
                                }
                            });
                    } else {
                        use pocket_library::windows_ce::PocketPcVersion;
                        ui.label("OS version");
                        crate::controller_ui::ComboBox::from_id_source("pocketpc_version")
                            .selected_text(draft.pocketpc_version.map_or("Default (WM 6.x)", PocketPcVersion::label))
                            .show_ui(ui, |ui| {
                                crate::controller_ui::selectable_value(ui, &mut draft.pocketpc_version, None, "Default (WM 6.x)");
                                for version in PocketPcVersion::ALL {
                                    crate::controller_ui::selectable_value(ui, &mut draft.pocketpc_version, Some(version), version.label());
                                }
                            })
                            .response.on_hover_text("Automatic uses the launch EXE and retained CAB minimum. Unknown targets use WM 6.x. Restart to apply.");
                    }
                    ui.end_row();
                    row(ui, "OEM model (readable text)", &mut draft.pocketpc_oem_info, "Default device identity");
                    row(ui, "Platform type (readable text)", &mut draft.pocketpc_platform_type, "PocketPC");
                    row(ui, "Random seed override (compatibility)", &mut draft.pocketpc_random_seed, "Empty = normal randomness");
                    ui.label("");
                    ui.add(egui::Label::new("Use to reproduce a legacy registration request. Decimal value; overrides every srand seed for this game. Not a hardware identity field. Leave empty for normal randomness.").wrap(true));
                    ui.end_row();
                    row(ui, "Owner name (PocketPC)", &mut draft.pocketpc_owner_name, "Device default");
                    row(ui, "Device name (Preset ID — ASCII)", &mut draft.pocketpc_device_name, "Device default");
                    row(ui, "Preset ID override (hexadecimal)", &mut draft.pocketpc_preset_id, "Empty = use device name/default");
                    row(ui, "PocketPC ID (Platform ID — hexadecimal)", &mut draft.pocketpc_device_id, "Device default");
                });
    }

    fn save_game_options(
        &mut self,
        id: String,
        draft: GameSettings,
        display: Option<DisplayChoices>,
    ) {
        self.grid.preview = false;
        self.stylus.editor = None;
        if self.screen != Screen::Run {
            self.release_all_keys();
        }
        if let Err(e) = self.library.update_settings(&id, draft.clone()) {
            self.status = format!("Could not save application settings: {e}");
            self.game_settings_draft = Some((id, draft, display));
            return;
        }
        self.cards.invalidate_display(&id);
        self.status = "Application settings saved.".into();
        self.screen = if self.running_game.is_some() {
            Screen::Run
        } else {
            Screen::Library
        };
    }

    fn ui_shaders(&mut self, ui: &mut egui::Ui) {
        let mut action = None;
        let mut preview = false;
        let mut save = false;
        let mut cancel = false;
        ui.horizontal_top(|ui| {
            let width = (ui.available_width() - ui.spacing().item_spacing.x).max(0.0);
            let library_width = (width / 3.0).max(220.0).min(width / 2.0);
            ui.vertical(|ui| {
                ui.set_width(library_width);
                action = self.shader_library.show(ui, &mut self.library);
            });
            ui.vertical(|ui| {
                ui.set_width(width - library_width);
                let Some(mut draft) = self.shader_library.draft.take() else {
                    ui.heading("Game configuration");
                    ui.weak("Select a game in the library to assign a shader or graphics pack.");
                    return;
                };
                let id = draft.id.clone();
                let Some(game) = self.library.get(&id) else {
                    return;
                };
                ui.heading(&game.display_name);
                let running = self.running_game.as_ref().is_some_and(|game| game.id == id);
                let live = running
                    && self.presentation.snapshot.is_some()
                    && self.reconstruction.is_some()
                    && !self.grid.live;
                self.shader_library
                    .choose(ui, &id, self.library.root(), &mut draft, live);
                ui.add_space(10.0);
                ui.horizontal_wrapped(|ui| {
                    let complete = !draft.pack.is_empty() && draft.shader.to_ascii_lowercase().ends_with(".glslp");
                    if crate::controller_ui::add_enabled(ui, complete, egui::Button::new("Export complete pack…"))
                            .on_hover_text("Bundle both selections, their settings, sources and textures. The ZIP filename names the pack.")
                            .clicked()
                    {
                        action = Some(crate::shader_library::Action::Export(crate::shader_library::Export::Complete));
                    }
                    save = crate::controller_ui::button(ui, "Save").clicked();
                    cancel = crate::controller_ui::button(ui, "Cancel").clicked();
                });
                let input = self.input_tx.as_ref().filter(|_| running);
                preview = self
                    .shader_library
                    .inspect(ui, input, self.library.root(), &mut draft);
                self.shader_library.draft = Some(draft);
            });
        });
        if let Some((purpose, name)) = self.shader_library.inspector.dialog.take() {
            self.open_file_dialog(purpose, None, name);
        }
        match action {
            Some(crate::shader_library::Action::Import) => {
                self.open_file_dialog(
                    crate::file_dialog::Purpose::ImportShader,
                    None,
                    String::new(),
                );
            }
            Some(crate::shader_library::Action::Export(export)) => {
                let filename = match &export {
                    crate::shader_library::Export::Item(name) => format!("{name}.zip"),
                    crate::shader_library::Export::Complete => "My Pack.zip".to_owned(),
                };
                self.open_file_dialog(crate::file_dialog::Purpose::ExportShader, None, filename);
                self.shader_library.exporting = Some(export);
            }
            Some(crate::shader_library::Action::Removed(file, retained)) => {
                let saved_off = self
                    .running_entry()
                    .is_some_and(|g| g.settings.display_shader.is_empty());
                let active = self.reconstruction.as_ref().is_some_and(|r| {
                    r.lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .external
                        .forget(&file, saved_off)
                });
                let message = if active {
                    "Shader removed. Restored the selected filter."
                } else if file
                    .to_str()
                    .is_some_and(pocket_session::graphics_pack::is_pack)
                {
                    "Pack removed. Restart any game using it."
                } else {
                    "Shader removed."
                };
                let message = match retained {
                    Some(path) => format!("{message} Files retained in {}", path.display()),
                    None => message.to_owned(),
                };
                self.control_notice = Some((message, Instant::now() + Duration::from_secs(4)));
            }
            None => {}
        }
        if preview {
            self.shader_library.return_from_highlight = true;
            self.release_all_keys();
            self.screen = Screen::Run;
        } else if save {
            self.save_shaders();
        } else if cancel {
            self.shader_library.draft = None;
            self.screen = if self.running_game.is_some() {
                Screen::Run
            } else {
                Screen::Library
            };
        } else if let (Some(tuner), Some(draft)) =
            (&self.shader_library.tuner, &self.shader_library.draft)
        {
            self.apply_display_shader(&draft.shader, &tuner.values);
            self.screen = Screen::Run;
            self.release_all_keys();
            ui.ctx().request_repaint();
        }
    }

    fn save_shaders(&mut self) {
        let Some(draft) = self.shader_library.draft.take() else {
            return;
        };
        let Some(game) = self.library.get(&draft.id) else {
            return;
        };
        // Merge into the latest settings, including any F7/F9 changes while tuning.
        let mut settings = game.settings.clone();
        let running = self
            .running_game
            .as_ref()
            .is_some_and(|game| game.id == draft.id);
        let restart = settings.graphics_pack != draft.pack && running;
        settings.display_shader = draft.shader.clone();
        settings.graphics_pack = draft.pack.clone();
        settings.shader_parameters = draft.values.clone();
        if let Err(error) = self.library.update_settings(&draft.id, settings) {
            self.status = format!("Could not save shader settings: {error}");
            self.shader_library.draft = Some(draft);
            self.restore_saved_shader();
            self.screen = Screen::Shaders;
            return;
        }
        self.status = if restart {
            "Restart the game to apply graphics pack changes."
        } else {
            "Shader settings saved."
        }
        .into();
        if running {
            self.shader_library.bypass = false;
            self.apply_display_shader(&draft.shader, &draft.values);
        }
        self.screen = if self.running_game.is_some() {
            Screen::Run
        } else {
            Screen::Library
        };
    }

    fn apply_display_shader(&self, name: &str, values: &pocket_library::shader_preset::Values) {
        if let Some(renderer) = &self.reconstruction {
            renderer
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .external
                .select(self.library.root(), name, values);
        }
    }

    fn running_entry(&self) -> Option<&GameEntry> {
        self.library.get(&self.running_game.as_ref()?.id)
    }

    fn restore_saved_shader(&self) {
        if let (Some(renderer), Some(game)) = (&self.reconstruction, self.running_entry()) {
            renderer
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .external
                .restore(
                    self.library.root(),
                    &game.settings.display_shader,
                    &game.settings.shader_parameters,
                );
        }
    }

    fn ui_tune_shader(&mut self, ui: &mut egui::Ui, bounds: Rect, screen: Rect) {
        use crate::shader_library::TuneAction;
        let Some(draft) = self.shader_library.draft.as_mut() else {
            return;
        };
        let Some(tuner) = self.shader_library.tuner.as_mut() else {
            return;
        };
        let action = tuner.show(ui, &draft.shader, bounds, screen);
        if tuner.is_material() {
            match action {
                TuneAction::Save => {
                    if let Some(rule) = tuner.adjusted_rule() {
                        self.shader_library.inspector.finish_tuning(rule);
                    }
                }
                TuneAction::Cancel => {}
                TuneAction::Update if !tuner.update_material() => {
                    self.status = "Material preview ended. Capture materials again.".into();
                }
                _ => return,
            }
            self.shader_library.tuner = None;
            self.shader_library.return_from_highlight = false;
            self.release_all_keys();
            self.screen = Screen::Shaders;
            return;
        }
        match action {
            TuneAction::Save => {
                draft.values = std::mem::take(&mut tuner.values);
                self.shader_library.tuner = None;
                self.save_shaders();
            }
            TuneAction::Cancel => {
                self.shader_library.tuner = None;
                self.restore_saved_shader();
                self.release_all_keys();
                self.screen = Screen::Shaders;
            }
            TuneAction::Update => {
                if let Some(renderer) = &self.reconstruction {
                    renderer
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .external
                        .tune(&draft.shader, &tuner.values);
                }
            }
            TuneAction::None => {}
        }
    }

    fn set_fullscreen(&mut self, ctx: &egui::Context, enabled: bool) {
        self.release_all_keys();
        if enabled && !ctx.input(|i| i.viewport().fullscreen.unwrap_or(false)) {
            self.fullscreen_window_size = ctx.input(|i| i.viewport().inner_rect.map(|r| r.size()));
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(enabled));
    }

    fn ui_game_only(&mut self, ui: &mut egui::Ui, fullscreen: bool) {
        let bounds = ui.available_rect_before_wrap();
        if self.direct_keyboard {
            ui.horizontal(|ui| {
                ui.set_visible(self.shader_library.tuner.is_none());
                ui.add_space(crate::fullscreen_layout::host_actions_padding(
                    ui.available_width(),
                    ui.spacing().item_spacing.x,
                ));
                self.ui_pocketpc_host_actions(ui);
            });
        }
        let Some(frame) = self.presentation.snapshot.as_ref() else {
            self.paint_game_loading(ui, ui.available_rect_before_wrap());
            return;
        };
        let guest_size = Vec2::new(frame.width as f32, frame.height as f32);
        let native = if self.running_is_gizmondo {
            self.gizmondo_presentation_size(frame)
        } else if self.game_rotation.is_quarter_turn() {
            [frame.texture_height, frame.texture_width]
        } else {
            [frame.texture_width, frame.texture_height]
        };
        let mut available = ui.available_rect_before_wrap();
        if self.grid.live {
            available.max.y -= crate::fullscreen_layout::LIVE_GRID_CONTROLS_HEIGHT;
        }
        self.stylus.touch = [0.0; 4];
        let dpi = ui.ctx().pixels_per_point();
        let physical = [
            (available.width() * dpi).floor() as u32,
            (available.height() * dpi).floor() as u32,
        ];
        let [left, top, width, height] = if fullscreen {
            let fit = crate::fullscreen_layout::panel_fullscreen_fit(physical, native);
            if fit.width > physical[0] || fit.height > physical[1] {
                crate::fullscreen_layout::aspect_fit(physical, native)
            } else {
                [fit.left, fit.top, fit.width, fit.height]
            }
        } else {
            crate::fullscreen_layout::direct_keyboard_fit(
                physical,
                Self::pocketpc_panel_size(frame, self.game_rotation),
                self.upscale_x2,
            )
        };
        let rect = Rect::from_min_size(
            available.min + Vec2::new(left as f32, top as f32) / dpi,
            Vec2::new(width as f32, height as f32) / dpi,
        );
        self.paint_guest_frame(ui, rect);
        if self.direct_keyboard && self.shader_library.tuner.is_some() {
            self.ui_tune_shader(ui, bounds, rect);
        }
        if self.grid.live {
            self.ui_live_grid(ui, rect, available.bottom());
        }
        if self.running_windows_ce {
            self.handle_pointer_clipped(ui.ctx(), &rect, guest_size, available);
        } else {
            self.handle_pointer(ui.ctx(), &rect, guest_size);
        }
    }

    fn ui_pocketpc_host_actions(&mut self, ui: &mut egui::Ui) {
        use crate::fullscreen_layout::{EXIT_WIDTH, ROTATE_WIDTH};
        let button = |label| {
            egui::Button::new(label)
                .fill(Color32::from_rgb(169, 89, 45))
                .stroke(egui::Stroke::new(1.0, Color32::from_rgb(207, 139, 88)))
                .rounding(8.0)
        };
        if ui
            .add_sized(Vec2::new(EXIT_WIDTH, 24.0), button("EXIT"))
            .clicked()
        {
            self.return_to_library(ui.ctx());
        }
        if ui
            .add_sized(Vec2::new(ROTATE_WIDTH, 24.0), button("↻"))
            .on_hover_text("Rotate the screen clockwise")
            .clicked()
        {
            self.cycle_rotation(ui.ctx());
        }
    }

    fn ui_run(&mut self, ui: &mut egui::Ui) {
        if self.direct_keyboard {
            self.ui_game_only(ui, false);
        } else if self.running_is_gizmondo {
            self.ui_gizmondo(ui);
        } else {
            self.ui_pocketpc(ui);
        }
        if self.runner.wait_cursor() {
            ui.output_mut(|out| out.cursor_icon = egui::CursorIcon::Wait);
        }
    }

    /// Host presentation only: fixed controls, native pixels and the existing inverse input transform.
    fn ui_pocketpc(&mut self, ui: &mut egui::Ui) {
        let mut bounds = ui.available_rect_before_wrap();
        if self.grid.live {
            bounds.max.y -= crate::fullscreen_layout::LIVE_GRID_CONTROLS_HEIGHT;
        }
        ui.painter()
            .rect_filled(bounds, 0.0, Color32::from_rgb(8, 13, 21));
        let gap = crate::fullscreen_layout::POCKET_PC_GAP;
        let side =
            (bounds.width() * 0.19).clamp(72.0, crate::fullscreen_layout::POCKET_PC_MAX_SIDE);
        let top = bounds.top() + crate::fullscreen_layout::POCKET_PC_TOOLBAR_HEIGHT;
        if self.shader_library.tuner.is_none() {
            self.ui_pocketpc_controls(ui, bounds, side, top);
        } else {
            self.stylus.touch = [0.0; 4];
        }
        let room = Rect::from_min_max(
            Pos2::new(bounds.left() + side + 2.0 * gap, top),
            Pos2::new(bounds.right() - side - 2.0 * gap, bounds.bottom() - gap),
        );
        if let Some(frame) = self.presentation.snapshot.as_ref() {
            let guest = Vec2::new(frame.width as f32, frame.height as f32);
            let panel = Self::pocketpc_panel_size(frame, self.game_rotation);
            let dpi = ui.ctx().pixels_per_point();
            let [left, top, width, height] = crate::fullscreen_layout::windowed_fit(
                [
                    (room.width().max(1.0) * dpi).floor() as u32,
                    (room.height().max(1.0) * dpi).floor() as u32,
                ],
                panel,
                self.upscale_x2,
            );
            // Physical-pixel origin as well as size: fractional host DPI must not soften x1.
            let origin = Pos2::new(
                (room.left() * dpi).round() / dpi,
                (room.top() * dpi).round() / dpi,
            );
            let rect = Rect::from_min_size(
                origin + Vec2::new(left as f32, top as f32) / dpi,
                Vec2::new(width as f32, height as f32) / dpi,
            );
            ui.allocate_ui_at_rect(room, |ui| {
                ui.set_clip_rect(room.intersect(ui.clip_rect()));
                self.paint_guest_frame(ui, rect);
                self.handle_pointer_clipped(ui.ctx(), &rect, guest, room);
            });
            if self.shader_library.tuner.is_some() {
                self.ui_tune_shader(ui, bounds, rect);
            }
            if self.grid.live {
                self.ui_live_grid(ui, rect, bounds.bottom());
            }
        } else {
            self.paint_game_loading(ui, room);
        }
        ui.allocate_rect(bounds, Sense::hover());
    }

    fn ui_pocketpc_controls(&mut self, ui: &mut egui::Ui, bounds: Rect, side: f32, top: f32) {
        let gap = crate::fullscreen_layout::POCKET_PC_GAP;
        let pad = side.min((bounds.height() - 60.0).max(30.0) * 0.45);
        let pad_top = bounds.bottom() - pad - gap;
        let cell_w = (side - gap) / 2.0;
        let cell_h = ((pad_top - 18.0 - top - gap) / 2.0).max(20.0);
        let buttons = pocketpc_virtual_buttons(
            self.running_smartphone_keypad,
            self.running_swap_button_groups,
        );
        let banks = [
            (bounds.left() + gap, &buttons[..4]),
            (bounds.right() - side - gap, &buttons[4..8]),
        ];
        for (x, bank) in banks {
            for (i, (label, guest)) in bank.iter().copied().enumerate() {
                let rect = Rect::from_min_size(
                    Pos2::new(
                        x + (i % 2) as f32 * (cell_w + gap),
                        top + (i / 2) as f32 * (cell_h + gap),
                    ),
                    Vec2::new(cell_w, cell_h),
                );
                ui.allocate_ui_at_rect(rect, |ui| self.vbutton_size(ui, label, guest, rect.size()));
            }
        }
        // Auxiliary keys are deliberately short; host actions share the orange palette.
        let toolbar_w = 298.0;
        let toolbar = Rect::from_min_size(
            Pos2::new(bounds.center().x - toolbar_w / 2.0, bounds.top() + 4.0),
            Vec2::new(toolbar_w, 26.0),
        );
        ui.allocate_ui_at_rect(toolbar, |ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            ui.horizontal(|ui| {
                for (label, guest) in buttons[8..].iter().copied() {
                    self.vbutton_size(ui, label, guest, Vec2::new(52.0, 24.0));
                }
                ui.add_space(10.0);
                self.ui_pocketpc_host_actions(ui);
            });
        });
        let dpad_rect =
            Rect::from_min_size(Pos2::new(bounds.left() + gap, pad_top), Vec2::splat(pad));
        let cell = pad / 3.0;
        ui.painter()
            .circle_filled(dpad_rect.center(), pad / 2.0, Color32::from_rgb(16, 24, 36));
        for (label, guest, col, row) in [
            ("▲", GuestButton::DpadUp, 1, 0),
            ("▼", GuestButton::DpadDown, 1, 2),
            ("◀", GuestButton::DpadLeft, 0, 1),
            ("▶", GuestButton::DpadRight, 2, 1),
        ] {
            let rect = Rect::from_min_size(
                dpad_rect.min + Vec2::new(col as f32 * cell, row as f32 * cell),
                Vec2::splat(cell),
            );
            ui.allocate_ui_at_rect(rect, |ui| self.vbutton_size(ui, label, guest, rect.size()));
        }
        ui.painter().circle_filled(
            dpad_rect.center(),
            cell * 0.5,
            Color32::from_rgb(23, 34, 48),
        );
        let stick = Rect::from_min_size(
            Pos2::new(bounds.right() - gap - pad, pad_top),
            Vec2::splat(pad),
        );
        self.ui_stylus_pad_at(ui, stick);
    }

    fn ui_stylus_pad_at(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let response = ui.interact(rect, ui.id().with("ppc_aim"), Sense::drag());
        let mut offset = Vec2::ZERO;
        if pointer_held_in(ui.ctx(), &rect.intersect(ui.clip_rect())) {
            if let Some(pos) = response.interact_pointer_pos() {
                offset = (pos - rect.center()) / (rect.width() * 0.4).max(1.0);
                if offset.length() > 1.0 {
                    offset = offset.normalized();
                }
            }
        }
        self.stylus.touch = [
            (-offset.y).max(0.0),
            offset.y.max(0.0),
            (-offset.x).max(0.0),
            offset.x.max(0.0),
        ];
        ui.painter().circle_filled(
            rect.center(),
            rect.width() * 0.46,
            Color32::from_rgb(16, 24, 36),
        );
        ui.painter().circle_stroke(
            rect.center(),
            rect.width() * 0.46,
            egui::Stroke::new(1.0, Color32::from_rgb(80, 96, 120)),
        );
        ui.painter().circle_filled(
            rect.center() + offset * rect.width() * 0.28,
            rect.width() * 0.16,
            Color32::from_rgb(48, 58, 71),
        );
    }

    /// Render one virtual button. Pressed-while-pointer-is-down
    /// generates `WM_KEYDOWN` once; releasing fires `WM_KEYUP`.
    ///
    /// The held state comes from [`pointer_held_in`] rather than from
    /// the `Response`, because egui stops calling a still-held press a
    /// click after 0.8 s — see that function.
    fn vbutton_size(&mut self, ui: &mut egui::Ui, label: &str, guest: GuestButton, size: Vec2) {
        let vk = rotate_direction_vk(guest.vk(), (4 - rotation_turns(self.game_rotation)) % 4);
        let mut button = egui::Button::new(
            RichText::new(label)
                .size(if size.y < 30.0 { 12.0 } else { 16.0 })
                .strong(),
        )
        .min_size(size)
        .fill(Color32::from_rgb(48, 58, 71))
        .stroke(egui::Stroke::new(1.0, Color32::from_rgb(80, 96, 120)))
        .rounding(10.0);
        if self.held.is_held(vk) {
            button = button.fill(Color32::from_rgb(80, 130, 255));
        }
        let keys = self.library.config().keybindings.keys_for(guest).join(", ");
        let response = ui.add_sized(size, button);
        // Naming the keyboard shortcut on the button is how a user
        // discovers what their own bindings ended up as.
        let response = if keys.is_empty() {
            response.on_hover_text(format!("{} (no key bound)", guest.label()))
        } else {
            response.on_hover_text(format!("{} — {keys}", guest.label()))
        };
        let now_pressed = !(self.grid.live && self.stylus.editor.is_some())
            && pointer_held_in(ui.ctx(), &response.rect.intersect(ui.clip_rect()));
        self.update_pointer_button(vk, now_pressed);
    }

    /// Host-only Gizmondo controls; guest key codes and user bindings are unchanged.
    fn ui_gizmondo(&mut self, ui: &mut egui::Ui) {
        let fullscreen = ui.ctx().input(|i| i.viewport().fullscreen.unwrap_or(false));
        let native = self
            .presentation
            .snapshot
            .as_ref()
            .map_or([320, 240], |f| self.gizmondo_presentation_size(f));
        let guest = self
            .presentation
            .snapshot
            .as_ref()
            .map_or(Vec2::new(320., 240.), |f| {
                Vec2::new(f.width as f32, f.height as f32)
            });
        let bounds = ui
            .allocate_exact_size(ui.available_size(), Sense::hover())
            .0;
        let layout = crate::gizmondo_layout::calculate(
            [bounds.width(), bounds.height()],
            native,
            ui.ctx().pixels_per_point(),
            if fullscreen {
                None
            } else {
                Some(if self.upscale_x2 { 2 } else { 1 })
            },
        );
        let rect = |r: crate::gizmondo_layout::BoxRect| {
            Rect::from_min_size(bounds.min + Vec2::new(r.x, r.y), Vec2::new(r.w, r.h))
        };
        ui.painter()
            .rect_filled(bounds, 0., Color32::from_rgb(8, 13, 21));
        ui.painter().text(
            bounds.min + Vec2::new(12., 12.),
            egui::Align2::LEFT_CENTER,
            "PocketHLE-Reborn · Gizmondo",
            egui::FontId::proportional(13.),
            Color32::from_gray(220),
        );
        let screen = rect(layout.screen);
        ui.painter().rect_filled(screen, 0., Color32::BLACK);
        if self.presentation.texture.is_some() {
            self.paint_guest_frame(ui, screen);
            self.handle_pointer(ui.ctx(), &screen, guest);
        } else {
            self.paint_game_loading(ui, screen);
        }
        if self.shader_library.tuner.is_some() {
            let mut controls = bounds;
            controls.min.y = rect(layout.functions[0]).top();
            self.ui_tune_shader(ui, controls, screen);
            return;
        }
        for (i, (caption, button)) in [
            ("HOME", GuestButton::GizPiano1),
            ("VOLUME", GuestButton::GizPiano2),
            ("BRIGHTNESS", GuestButton::GizPiano3),
            ("GEOFENCE", GuestButton::GizPiano4),
            ("POWER", GuestButton::GizPiano5),
        ]
        .into_iter()
        .enumerate()
        {
            self.giz_button(
                ui,
                rect(layout.functions[i]),
                GizIcon::Function(i),
                caption,
                button,
                false,
            );
        }
        if ui
            .put(
                rect(layout.functions[5]),
                egui::Button::new("EXIT")
                    .fill(Color32::from_rgb(169, 89, 45))
                    .stroke(egui::Stroke::new(1.0, Color32::from_rgb(207, 139, 88)))
                    .rounding(8.0),
            )
            .on_hover_text("Return to library")
            .clicked()
        {
            self.return_to_library(ui.ctx());
        }
        for (i, (label, button)) in [("L", GuestButton::Soft1), ("R", GuestButton::Soft2)]
            .into_iter()
            .enumerate()
        {
            self.giz_button(
                ui,
                rect(layout.shoulders[i]),
                GizIcon::Text(label),
                label,
                button,
                false,
            );
        }
        for (i, (symbol, button)) in [
            ("▲", GuestButton::DpadUp),
            ("◀", GuestButton::DpadLeft),
            ("▶", GuestButton::DpadRight),
            ("▼", GuestButton::DpadDown),
        ]
        .into_iter()
        .enumerate()
        {
            self.giz_button(
                ui,
                rect(layout.directions[i]),
                GizIcon::Text(symbol),
                "D-pad",
                button,
                false,
            );
        }
        let pad = rect(layout.dpad);
        ui.painter().circle_filled(
            pad.center(),
            pad.width() / 5.0,
            Color32::from_rgb(20, 28, 40),
        );
        ui.painter().circle_stroke(
            pad.center(),
            pad.width() / 5.0,
            egui::Stroke::new(1.5, Color32::from_rgb(80, 96, 120)),
        );
        for (i, (caption, button)) in [
            ("STOP", GuestButton::ButtonA),
            ("REW", GuestButton::ButtonC),
            ("FWD", GuestButton::ButtonB),
            ("PLAY", GuestButton::Action),
        ]
        .into_iter()
        .enumerate()
        {
            self.giz_button(
                ui,
                rect(layout.actions[i]),
                GizIcon::Media(i),
                caption,
                button,
                true,
            );
        }
    }

    fn giz_button(
        &mut self,
        ui: &mut egui::Ui,
        rect: Rect,
        icon: GizIcon,
        caption: &str,
        button: GuestButton,
        round: bool,
    ) {
        let vk = button.vk();
        let hit = rect.intersect(ui.clip_rect());
        let mut pressed = pointer_held_in(ui.ctx(), &hit);
        if round {
            let shape = crate::gizmondo_layout::BoxRect {
                x: rect.left(),
                y: rect.top(),
                w: rect.width(),
                h: rect.height(),
            };
            pressed &= ui.ctx().input(|i| {
                i.pointer
                    .press_origin()
                    .is_some_and(|p| shape.contains([p.x, p.y], true))
                    && i.pointer
                        .interact_pos()
                        .is_some_and(|p| shape.contains([p.x, p.y], true))
            });
        }
        self.update_pointer_button(vk, pressed);
        let held = self.held.is_held(vk);
        let fill = if held {
            Color32::from_rgb(50, 136, 191)
        } else {
            Color32::from_rgb(48, 58, 71)
        };
        let outline = egui::Stroke::new(
            1.5,
            if held {
                Color32::from_rgb(145, 214, 255)
            } else {
                Color32::from_rgb(80, 96, 120)
            },
        );
        if round {
            ui.painter()
                .circle(rect.center(), rect.width() / 2., fill, outline);
        } else {
            ui.painter().rect(rect, 10., fill, outline);
        }
        match icon {
            GizIcon::Text(symbol) => {
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    symbol,
                    egui::FontId::proportional((rect.height() * 0.36).clamp(14., 34.)),
                    Color32::WHITE,
                );
            }
            _ => {
                let mut label_size = (rect.width() * 0.16)
                    .clamp(8., 12.)
                    .min(((rect.width() - 8.) / (caption.len().max(1) as f32 * 0.65)).max(6.));
                if matches!(icon, GizIcon::Function(_)) {
                    label_size = (label_size * 2.0 / 3.0).max(6.0);
                }
                let center = rect.center() - Vec2::new(0., label_size * 0.60);
                paint_giz_icon(
                    ui.painter(),
                    center,
                    rect.width().min(rect.height()) * 0.22,
                    icon,
                );
                ui.painter().text(
                    Pos2::new(rect.center().x, rect.bottom() - 5.),
                    egui::Align2::CENTER_BOTTOM,
                    caption,
                    egui::FontId::proportional(label_size),
                    Color32::WHITE,
                );
            }
        }
        let keys = self
            .library
            .config()
            .keybindings
            .keys_for(button)
            .join(", ");
        ui.interact(
            rect,
            ui.make_persistent_id(("giz_button", vk)),
            Sense::click_and_drag(),
        )
        .on_hover_text(if keys.is_empty() {
            format!("{caption} — keyboard: unbound")
        } else {
            format!("{caption} — keyboard: {keys}")
        });
    }

    fn media_command(&self, command: SystemMediaCommand) {
        if let Some(tx) = &self.input_tx {
            let _ = tx.send(InputCommand::SystemMedia(command));
        }
    }

    fn media_active(&self) -> bool {
        self.system_media
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    fn ui_system_media(&self, ctx: &egui::Context, display: Rect) {
        let media = self
            .system_media
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let Some(media) = media else { return };
        let has_progress = media.duration.is_finite() && media.duration > 0.0;
        let height = if has_progress { 34.0 } else { 25.0 };
        ctx.request_repaint_after(Duration::from_secs(1));
        egui::Area::new(egui::Id::new("system_media_controls"))
            .order(egui::Order::Foreground)
            .fixed_pos(display.left_bottom() - Vec2::new(0.0, height))
            .constrain(false)
            .show(ctx, |ui| {
                ui.set_width(display.width());
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                let panel =
                    Rect::from_min_size(ui.cursor().min, Vec2::new(display.width(), height));
                ui.painter()
                    .rect_filled(panel, 0.0, Color32::from_black_alpha(225));
                if has_progress {
                    ui.add(
                        egui::ProgressBar::new((media.position() / media.duration) as f32)
                            .desired_width(display.width())
                            .desired_height(9.0),
                    );
                }
                ui.horizontal(|ui| {
                    for (label, command, enabled) in [
                        ("−10 s", SystemMediaCommand::Rewind, has_progress),
                        (
                            if media.paused { "Play" } else { "Pause" },
                            SystemMediaCommand::TogglePause,
                            true,
                        ),
                        ("Stop", SystemMediaCommand::Stop, true),
                        ("+10 s", SystemMediaCommand::Forward, has_progress),
                    ] {
                        if ui
                            .add_enabled(
                                enabled,
                                egui::Button::new(label)
                                    .min_size(Vec2::new(display.width() / 4.0, 25.0)),
                            )
                            .clicked()
                        {
                            self.media_command(command);
                        }
                    }
                });
            });
    }

    fn cycle_rotation(&mut self, ctx: &egui::Context) {
        if self.presentation.snapshot.is_none() {
            return;
        }
        self.release_all_keys();
        let next = RotationPref::ALL[(usize::from(rotation_turns(self.game_rotation)) + 1) % 4];
        self.game_rotation = next;
        self.persist_rotation(next);
        ctx.request_repaint();
    }

    fn toggle_shader(&mut self) {
        if self.screen != Screen::Run {
            return;
        }
        if let Some(tuner) = self
            .shader_library
            .tuner
            .as_mut()
            .filter(|t| !t.is_material())
        {
            tuner.original = !tuner.original;
        } else if self
            .running_entry()
            .is_some_and(|g| !g.settings.display_shader.is_empty())
        {
            self.shader_library.bypass = !self.shader_library.bypass;
        }
    }

    pub fn request_startup_window(&mut self, fullscreen: bool) {
        self.startup_window = Some(fullscreen);
    }

    pub fn launch_from_command_line(&mut self, game: &GameEntry, filter: Option<usize>) {
        let mut game = game.clone();
        if let Some(filter) = filter.and_then(|i| UpscaleFilter::ALL.get(i)).copied() {
            game.settings.upscale_filter = filter.id().into();
        }
        self.selected_game = Some(game.id.clone());
        // Preserve the normal launch path, including required startup prompts.
        self.spawn_run(&game);
    }
}

/// Is the primary pointer button held down, with the press having
/// started inside `rect`?
///
/// `Response::is_pointer_button_down_on` cannot answer this for a
/// widget that senses clicks: egui gives up on a press being a click
/// after `MAX_CLICK_DURATION` (0.8 s in 0.27) and clears the
/// interaction's `potential_click_id`, at which point the response
/// reports "not down" even though the user never let go. That is the
/// bug where holding a virtual button with the mouse released itself
/// after about a second while the Android pad — which tracks
/// ACTION_DOWN/UP itself — held fine. Reading the pointer state has no
/// such timeout, and keying off `press_origin` keeps the button held
/// even if the pointer drifts off it, which is what a user dragging
/// their thumb across a D-pad expects.
fn pointer_held_in(ctx: &egui::Context, rect: &Rect) -> bool {
    crate::desktop_pointer::held_in(ctx, rect)
}

fn rotated_pointer_to_game(
    local: Vec2,
    display_size: Vec2,
    game_size: Vec2,
    rotation: RotationPref,
) -> (u16, u16) {
    let u = (local.x / display_size.x).clamp(0.0, 1.0);
    let v = (local.y / display_size.y).clamp(0.0, 1.0);
    // Un-rotate: the guest only ever knows about its own unturned
    // panel, so a tap has to be mapped back through the same quarter
    // turn the presentation applied.
    let (x, y) = match rotation {
        RotationPref::None => (u, v),
        RotationPref::Cw90 => (v, 1.0 - u),
        RotationPref::Half => (1.0 - u, 1.0 - v),
        RotationPref::Ccw90 => (1.0 - v, u),
    };
    let max_x = game_size.x.max(1.0) as u32 - 1;
    let max_y = game_size.y.max(1.0) as u32 - 1;
    (
        ((x * game_size.x).floor() as u32).min(max_x) as u16,
        ((y * game_size.y).floor() as u32).min(max_y) as u16,
    )
}

impl PocketLauncher {
    fn finish_shared_gpu_worker(&mut self) {
        self.runner.stop_shared_worker(
            &mut self.shared_gpu_context,
            &mut self.input_tx,
            &mut self.frame_rx,
            &mut self.run_thread,
        );
    }
}
impl Drop for PocketLauncher {
    fn drop(&mut self) {
        self.finish_shared_gpu_worker();
    }
}

impl eframe::App for PocketLauncher {
    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        self.cancel_center_tap();
        self.finish_shared_gpu_worker();
        self.shader_library.inspector.finish_export();
        self.recording
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .finish_and_wait();
        if let (Some(gl), Some(renderer)) = (gl, self.reconstruction.take()) {
            renderer
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .destroy(gl);
        }
    }
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        if self.screen == Screen::InputSettings
            || (self.screen == Screen::Run && !ctx.wants_keyboard_input())
        {
            crate::host_shortcuts::normalize_number_row(raw);
        }
        if self.screen == Screen::Run {
            let active = self.media_active();
            raw.events.retain(|event| {
                let egui::Event::Key { key, pressed, .. } = event else {
                    return true;
                };
                let (index, command) = match key {
                    egui::Key::Enter => (0, SystemMediaCommand::TogglePause),
                    egui::Key::Escape => (1, SystemMediaCommand::Stop),
                    _ => return true,
                };
                let captured = self.media_keys_down[index];
                if *pressed && active {
                    self.media_keys_down[index] = true;
                    return false;
                }
                if !*pressed && captured {
                    self.media_keys_down[index] = false;
                    if active {
                        self.media_command(command);
                    }
                    return false;
                }
                true
            });
        }
        crate::desktop_pointer::finish_missing_releases(ctx, raw);
        self.controller_ui.prepare_input(
            ctx,
            raw,
            self.screen != Screen::Run
                || (self.grid.live && self.stylus.editor.is_some())
                || self.run_diagnostic.is_some()
                || self.file_dialog.is_some()
                || self.startup.shell.is_some()
                || self.restore_archive.is_some(),
        );
    }
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.update_frame_input(ctx);
        // Early-return dialogs retain ordinary host repaint behavior. Only a
        // complete Run update enables image-driven redraws.
        ctx.data_mut(|data| {
            data.insert_temp(egui::Id::new("pockethle.frame_driven_ui"), false);
        });
        self.prepare_viewport(ctx);

        crate::controller_ui::begin_frame(ctx);
        if self.screen != Screen::Library
            || self.library_tab != crate::deck_navigation::LibraryTab::Recordings
        {
            self.recordings_gallery.close_player();
        }
        self.drain_events(ctx);
        if self.screen == Screen::Run && self.runner.sms_prompts.show(ctx) {
            return;
        }
        self.poll_reconstruction(ctx);
        // These dialogs own controller input. Startup and import prompts below
        // instead consume actions collected by the normal gamepad pass.
        if self.show_blocking_dialog(ctx) {
            return;
        }
        self.update_recording();
        self.update_gamepad_input(ctx);
        self.update_controller_holds(ctx);
        if self.show_startup_or_import(ctx) {
            return;
        }
        self.handle_physical_keyboard(ctx);
        self.update_stylus_input(ctx);
        if !self.pending_binding_commands.borrow().is_empty() {
            ctx.request_repaint();
        }
        self.drain_events(ctx);
        self.update_screenshot();
        let console_only = self.update_viewport(ctx);
        self.ui_main_panels(ctx, console_only);
        self.schedule_repaint(ctx);
    }
}

fn compatibility_display(ui: &mut egui::Ui, display: DisplayChoices, screen: &mut ScreenPref) {
    ui.label("Orientation");
    let mut landscape = screen.is_landscape();
    ui.horizontal(|ui| {
        for (value, label) in [(false, "Portrait"), (true, "Landscape")] {
            crate::controller_ui::selectable_value(ui, &mut landscape, value, label);
        }
    });
    if landscape != screen.is_landscape() {
        *screen = display.reorient(*screen);
    }
    ui.end_row();
    ui.label("Resolution");
    crate::controller_ui::ComboBox::from_id_source("launch_resolution")
        .selected_text(display.resolution(*screen))
        .show_ui(ui, |ui| {
            for choice in ScreenPref::ALL {
                if choice.is_landscape() == landscape {
                    crate::controller_ui::selectable_value(
                        ui,
                        screen,
                        choice,
                        display.resolution(choice),
                    );
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_identity_options_preserves_both_device_profiles() {
        let ctx = egui::Context::default();
        let original = GameSettings {
            pocketpc_owner_name: "Test owner".into(),
            pocketpc_random_seed: "123".into(),
            pocketpc_preset_id: "00112233".into(),
            ..Default::default()
        };
        let mut draft = original.clone();
        for ce in [false, true, false] {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                crate::controller_ui::begin_frame(ctx);
                egui::CentralPanel::default().show(ctx, |ui| {
                    PocketLauncher::game_identity_grid(ui, &mut draft, ce);
                });
            });
            assert_eq!(draft, original);
        }
    }

    #[test]
    fn toolbar_targets_selection_after_worker_finishes() {
        let mut running = Some(RunningGame {
            id: "A".into(),
            display_name: "First".into(),
        });
        assert_eq!(toolbar_game_id(running.as_ref(), Some("B")), Some("A"));
        running = None;
        assert_eq!(toolbar_game_id(running.as_ref(), Some("B")), Some("B"));
        assert_eq!(toolbar_game_id(running.as_ref(), None), None);
    }

    #[test]
    fn controller_selects_landscape_in_compatibility() {
        let game: GameEntry = serde_json::from_value(serde_json::json!({
            "platform":"pocket_pc", "id":"test", "display_name":"Test",
            "source_cab":"test.cab", "executable":"extracted/test.exe",
            "imported_at":0, "settings":{}
        }))
        .unwrap();
        let advice =
            pocket_library::gpu_profile::ImportAdvice::for_game(&game, std::path::Path::new("."))
                .unwrap();
        let ctx = egui::Context::default();
        let mut nav = crate::controller_ui::Navigation::default();
        let mut screen = ScreenPref::Portrait;
        for key in [None, None, Some("DPadRight"), Some("South")] {
            if let Some(key) = key {
                nav.press(key);
            }
            let mut raw = egui::RawInput::default();
            nav.prepare_input(&ctx, &mut raw, true);
            let _ = ctx.run(raw, |ctx| {
                crate::controller_ui::begin_frame(ctx);
                egui::CentralPanel::default().show(ctx, |ui| {
                    crate::controller_ui::page_scope(ui, "pocketpc_launch_options", |ui| {
                        egui::Grid::new("compatibility_display")
                            .num_columns(2)
                            .show(ui, |ui| {
                                compatibility_display(ui, advice.display, &mut screen);
                                ui.end_row();
                            });
                    });
                });
                nav.show(ctx);
            });
            if let Some(key) = key {
                nav.release(key);
            }
        }
        assert_eq!(screen, ScreenPref::Landscape);
    }

    fn library_restore_pass(
        saved: LibraryViewport,
        fullscreen: bool,
        maximized: bool,
    ) -> (bool, Vec<egui::ViewportCommand>) {
        let ctx = egui::Context::default();
        let mut input = egui::RawInput::default();
        let viewport = input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
        viewport.fullscreen = Some(fullscreen);
        viewport.maximized = Some(maximized);
        viewport.inner_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1920.0, 1080.0)));
        let mut done = false;
        let output = ctx.run(input, |ctx| {
            done = saved.restore(ctx);
        });
        (
            done,
            output.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .clone(),
        )
    }

    #[test]
    fn library_windowed_restore_waits_for_fullscreen_exit_before_geometry() {
        let saved = LibraryViewport {
            fullscreen: false,
            maximized: false,
            size: Some(Vec2::new(960.0, 600.0)),
            position: Some(Pos2::new(70.0, 40.0)),
        };
        let (done, commands) = library_restore_pass(saved, true, false);
        assert!(!done);
        assert_eq!(commands, vec![egui::ViewportCommand::Fullscreen(false)]);
        // Only the next native acknowledgement allows restoring size/position.
        let (done, commands) = library_restore_pass(saved, false, false);
        assert!(done);
        assert_eq!(
            commands,
            vec![
                egui::ViewportCommand::OuterPosition(Pos2::new(70.0, 40.0)),
                egui::ViewportCommand::InnerSize(Vec2::new(960.0, 600.0))
            ]
        );
    }

    #[test]
    fn library_that_started_fullscreen_stays_fullscreen_without_resizing() {
        let saved = LibraryViewport {
            fullscreen: true,
            maximized: false,
            size: Some(Vec2::new(1920.0, 1080.0)),
            position: Some(Pos2::ZERO),
        };
        let (done, commands) = library_restore_pass(saved, false, false);
        assert!(!done);
        assert_eq!(commands, vec![egui::ViewportCommand::Fullscreen(true)]);
        let (done, commands) = library_restore_pass(saved, true, false);
        assert!(done);
        assert!(commands.is_empty());
    }

    #[test]
    fn library_maximized_restore_does_not_apply_game_or_monitor_size() {
        let saved = LibraryViewport {
            fullscreen: false,
            maximized: true,
            size: Some(Vec2::new(1920.0, 1040.0)),
            position: Some(Pos2::ZERO),
        };
        let (done, commands) = library_restore_pass(saved, true, false);
        assert!(!done);
        assert_eq!(commands, vec![egui::ViewportCommand::Fullscreen(false)]);
        let (done, commands) = library_restore_pass(saved, false, false);
        assert!(!done);
        assert_eq!(commands, vec![egui::ViewportCommand::Maximized(true)]);
        let (done, commands) = library_restore_pass(saved, false, true);
        assert!(done);
        assert!(commands.is_empty());
    }

    #[test]
    fn library_unmaximized_restore_waits_before_applying_saved_geometry() {
        let saved = LibraryViewport {
            fullscreen: false,
            maximized: false,
            size: Some(Vec2::new(960.0, 600.0)),
            position: None,
        };
        let (done, commands) = library_restore_pass(saved, false, true);
        assert!(!done);
        assert_eq!(commands, vec![egui::ViewportCommand::Maximized(false)]);
        let (done, commands) = library_restore_pass(saved, false, false);
        assert!(done);
        assert_eq!(
            commands,
            vec![egui::ViewportCommand::InnerSize(Vec2::new(960.0, 600.0))]
        );
    }

    #[test]
    fn displayed_fps_excludes_dropped_frames_repaints_and_capture_redraws() {
        let stats = FrameStats::default();
        // A producer can submit 400 images; only every seventh reaches paint.
        for image_id in 1..=400 {
            if image_id % 7 == 0 {
                for _ in 0..10 {
                    stats.record_frame(image_id);
                }
            }
        }
        assert_eq!(stats.state.lock().unwrap().1.completed(), 57);
        let capture_clone = stats.clone();
        capture_clone.record_frame(399);
        assert_eq!(stats.state.lock().unwrap().1.completed(), 57);
        let mut fresh_session = stats.clone();
        fresh_session.reset();
        assert_eq!(fresh_session.current_fps(), 0.0);
        assert_eq!(fresh_session.state.lock().unwrap().1.completed(), 0);
        stats.record_frame(401); // A previous session callback cannot affect the reset meter.
        assert_eq!(fresh_session.state.lock().unwrap().1.completed(), 0);
    }

    #[test]
    fn physical_swap_matches_classic_slots_and_leaves_other_keys_unchanged() {
        for (source, destination) in [
            (0x11, 0xc4),
            (0xc2, 0x10),
            (0x0d, 0xc3),
            (0xc1, 0x20),
            (0xc4, 0x11),
            (0x10, 0xc2),
            (0xc3, 0x0d),
            (0x20, 0xc1),
        ] {
            assert_eq!(swapped_pocketpc_physical_vk(source, true), destination);
            assert_eq!(swapped_pocketpc_physical_vk(source, false), source);
            assert_eq!(swapped_pocketpc_physical_vk(destination, true), source);
        }
        for vk in [0x25, 0x26, 0x27, 0x28, 0x09, 0x1b, 0x72, 0x70] {
            assert_eq!(swapped_pocketpc_physical_vk(vk, true), vk);
        }
    }

    #[test]
    fn smartphone_virtual_slots_move_labels_and_delivered_keys_together() {
        use pocket_library::smartphone_keypad::{key, label};
        let phone = pocketpc_virtual_buttons(true, false);
        assert_eq!(
            phone.map(|(text, _)| text),
            ["F1", "1", "Enter", "7", "3", "F2", "9", "5", "*", "0", "#"]
        );
        assert_eq!(
            phone.map(|(_, button)| key(button.vk())),
            [0x70, 0x31, 0x0d, 0x37, 0x33, 0x71, 0x39, 0x35, 0x77, 0x30, 0x78]
        );
        let classic = pocketpc_virtual_buttons(false, false);
        assert_eq!(
            classic.map(|(text, _)| text),
            ["A", "P2", "Action", "P1", "P4", "C", "P3", "B", "TAB", "ESC", "TURBO"]
        );
        for smartphone in [false, true] {
            let normal = pocketpc_virtual_buttons(smartphone, false);
            let swapped = pocketpc_virtual_buttons(smartphone, true);
            for (slot, (text, button)) in swapped.into_iter().enumerate() {
                assert_eq!(
                    button.vk(),
                    swapped_pocketpc_physical_vk(normal[slot].1.vk(), true)
                );
                if smartphone {
                    assert_eq!(Some(text), label(button.vk()));
                }
            }
            for button in GuestButton::ALL {
                assert_eq!(
                    classic.iter().filter(|(_, b)| *b == button).count(),
                    swapped.iter().filter(|(_, b)| *b == button).count()
                );
            }
        }
    }

    #[test]
    fn smartphone_labels_and_keys_follow_the_physical_bank_swap() {
        use pocket_library::smartphone_keypad::{key, label};
        for (vk, phone_vk, phone_label) in [
            (0x11, 0x39, "9"),
            (0xc2, 0x30, "0"),
            (0x0d, 0x37, "7"),
            (0xc1, 0x78, "#"),
            (0xc4, 0x77, "*"),
            (0x10, 0x33, "3"),
            (0xc3, 0x0d, "Enter"),
            (0x20, 0x31, "1"),
        ] {
            let swapped = swapped_pocketpc_physical_vk(vk, true);
            assert_eq!(key(swapped), phone_vk);
            assert_eq!(label(swapped), Some(phone_label));
        }
    }

    #[test]
    fn deck_filter_steps_wrap_and_reverse_without_skipping_a_filter() {
        for filter in UpscaleFilter::ALL {
            assert_eq!(filter.stepped(true).stepped(false), filter);
            let mut current = filter;
            for _ in 0..UpscaleFilter::ALL.len() {
                current = current.stepped(true);
            }
            assert_eq!(current, filter);
        }
        assert_eq!(UpscaleFilter::Nearest.stepped(true), UpscaleFilter::None);
        assert_eq!(UpscaleFilter::None.stepped(false), UpscaleFilter::Nearest);
    }

    #[test]
    fn saved_filter_ids_restore_every_mode_and_unknown_ids_fall_back() {
        for filter in UpscaleFilter::ALL {
            assert_eq!(UpscaleFilter::from_id(filter.id()), filter);
        }
        assert_eq!(UpscaleFilter::from_id("future_filter"), UpscaleFilter::None);
    }
    #[test]
    fn ppc_side_pad_maps_display_directions_back_to_guest() {
        let up = GuestButton::DpadUp.vk();
        for (rotation, expected) in [
            (RotationPref::None, GuestButton::DpadUp),
            (RotationPref::Cw90, GuestButton::DpadLeft),
            (RotationPref::Half, GuestButton::DpadDown),
            (RotationPref::Ccw90, GuestButton::DpadRight),
        ] {
            let inverse = (4 - rotation_turns(rotation)) % 4;
            assert_eq!(rotate_direction_vk(up, inverse), expected.vk());
            for button in [
                GuestButton::Action,
                GuestButton::ButtonA,
                GuestButton::ButtonB,
                GuestButton::ButtonC,
                GuestButton::Soft1,
                GuestButton::Soft2,
                GuestButton::Turbo,
            ] {
                assert_eq!(rotate_direction_vk(button.vk(), inverse), button.vk());
            }
        }
    }

    #[test]
    fn direct_keyboard_uses_guest_virtual_keys_for_commands() {
        assert!(translated_key_text(0x32, "é"));
        assert!(translated_key_text(0x31, "!"));
        assert!(!translated_key_text(0x32, "éa"));
        let mut held = HeldButtons::default();
        held.pending_translation = Some(0x32);
        assert!(held.drain_all().is_empty());
        assert_eq!(held.pending_translation, None);
        assert!(translated_key_text(0x56, "v"));
        assert!(translated_key_text(0x20, " "));
        assert!(!translated_key_text(0x45, "é"));
        assert!(!translated_key_text(0x56, "ver"));
        assert!(!translated_key_text(0x56, "w"));
        use egui::Key;
        for (key, vk) in [
            (Key::V, 0x56),
            (Key::E, 0x45),
            (Key::R, 0x52),
            (Key::Enter, 13),
            (Key::Space, 32),
        ] {
            assert_eq!(windows_ce_virtual_key(key), Some(vk));
        }
    }

    use pocket_core::kernel::gapi;
    use pocket_library::KeyBindings;

    /// Drawing the on-screen pad must not cancel a key the user is
    /// holding on the keyboard. the virtual controls run every frame and releases
    /// its button as soon as the pointer is not on it, which — while
    /// both sources shared one set — sent a `WM_KEYUP` for a keyboard
    /// arrow that was still down, so JumpyBall's ball stopped steering
    /// on the desktop after the user had touched the pad once.
    #[test]
    fn the_on_screen_pad_does_not_release_a_key_held_on_the_keyboard() {
        let mut held = HeldButtons::default();
        let vk = GuestButton::DpadRight.vk();

        assert!(held.press(InputSource::Keyboard, vk));
        // The pad's per-frame "pointer is not on me" branch.
        assert!(
            !held.release(InputSource::Pointer, vk),
            "the pad never held this button, so it cannot release it"
        );
        assert!(held.is_held(vk), "the keyboard is still holding it");

        // Only letting go of the key itself reaches the guest.
        assert!(held.release(InputSource::Keyboard, vk));
        assert!(!held.is_held(vk));
    }

    /// The mirror case: while a button is held on the pad *and* on the
    /// keyboard, letting go of one of them must not tell the guest the
    /// button came up — otherwise a user resting a finger on the pad
    /// loses their keyboard hold and vice versa.
    #[test]
    fn a_button_stays_down_until_every_source_releases_it() {
        let mut held = HeldButtons::default();
        let vk = GuestButton::DpadLeft.vk();

        assert!(held.press(InputSource::Pointer, vk));
        assert!(
            !held.press(InputSource::Keyboard, vk),
            "the guest already saw WM_KEYDOWN for this button"
        );
        assert!(!held.release(InputSource::Pointer, vk));
        assert!(held.is_held(vk));
        assert!(held.release(InputSource::Keyboard, vk));
        assert!(!held.is_held(vk));
    }

    /// Closing the window has to release everything, from either source,
    /// or the guest is left with a stuck direction.
    #[test]
    fn draining_reports_every_held_button_once() {
        let mut held = HeldButtons::default();
        let up = GuestButton::DpadUp.vk();
        let action = GuestButton::Action.vk();
        held.press(InputSource::Keyboard, up);
        held.press(InputSource::Pointer, up);
        held.press(InputSource::Pointer, action);

        let mut drained = held.drain_all();
        drained.sort_unstable();
        let mut expected = vec![up, action];
        expected.sort_unstable();
        assert_eq!(drained, expected);
        assert!(!held.is_held(up));
        assert!(!held.is_held(action));
    }

    /// `pocket-library` cannot depend on the emulator (the Android
    /// launcher links it without one), so it repeats the GAPI virtual-key
    /// codes. A `gx.dll` title only reacts to the keys
    /// `GXGetDefaultKeys` named, so a drift between the two tables would
    /// silently stop the D-pad working.
    #[test]
    fn controller_keyboard_pointer_overlap_and_disconnect_release() {
        let mut held = HeldButtons::default();
        let vk = GuestButton::Action.vk();
        assert!(held.press(InputSource::Gamepad, vk));
        assert!(!held.press(InputSource::Keyboard, vk));
        assert!(!held.release(InputSource::Gamepad, vk));
        assert!(held.is_held(vk));
        assert!(!held.press(InputSource::Pointer, vk));
        assert!(!held.release(InputSource::Keyboard, vk));
        assert!(held.release(InputSource::Pointer, vk));
        assert!(held.press(InputSource::Gamepad, vk));
        assert_eq!(held.drain_all(), vec![vk]);
        assert!(!held.release(InputSource::Gamepad, vk));
    }

    #[test]
    fn guest_button_vks_match_the_gapi_table() {
        assert_eq!(GuestButton::DpadUp.vk(), gapi::VK_UP);
        assert_eq!(GuestButton::DpadDown.vk(), gapi::VK_DOWN);
        assert_eq!(GuestButton::DpadLeft.vk(), gapi::VK_LEFT);
        assert_eq!(GuestButton::DpadRight.vk(), gapi::VK_RIGHT);
        assert_eq!(GuestButton::Action.vk(), gapi::VK_RETURN);
    }

    /// The default desktop layout mirrors the Gizmondo skin while reusing the
    /// existing PocketPC/GAPI buttons wherever the guest VK is identical.
    #[test]
    fn default_bindings_match_the_gizmondo_layout() {
        let bindings = KeyBindings::default();
        for (key, expected) in [
            (egui::Key::Z, GuestButton::DpadUp),
            (egui::Key::S, GuestButton::DpadDown),
            (egui::Key::Q, GuestButton::DpadLeft),
            (egui::Key::D, GuestButton::DpadRight),
            (egui::Key::ArrowDown, GuestButton::Action),
            (egui::Key::ArrowUp, GuestButton::ButtonA),
            (egui::Key::ArrowRight, GuestButton::ButtonB),
            (egui::Key::ArrowLeft, GuestButton::ButtonC),
            (egui::Key::A, GuestButton::Soft1),
            (egui::Key::E, GuestButton::Soft2),
            (egui::Key::Num1, GuestButton::GizPiano1),
            (egui::Key::Num2, GuestButton::GizPiano2),
            (egui::Key::Num3, GuestButton::GizPiano3),
            (egui::Key::Num4, GuestButton::GizPiano4),
            (egui::Key::Num5, GuestButton::GizPiano5),
        ] {
            assert_eq!(
                pocket_library::keybindings::keyboard_button_for_profile(
                    &bindings,
                    key.name(),
                    true
                )
                .map(GuestButton::vk),
                Some(expected.vk()),
                "{} should drive {:?}",
                key.name(),
                expected
            );
        }
        assert_eq!(bindings.vk_for_key(egui::Key::F11.name()), None);
    }

    /// A quarter turn has to be undone on the way back in, or a tap
    /// lands somewhere the user did not touch.
    #[test]
    fn a_tap_is_unrotated_before_the_guest_sees_it() {
        let display = Vec2::new(320.0, 240.0);
        let game = Vec2::new(240.0, 320.0);
        // Top-left of a 90°-clockwise presentation is the bottom-left
        // corner of the guest's own portrait panel.
        let (x, y) =
            rotated_pointer_to_game(Vec2::new(0.0, 0.0), display, game, RotationPref::Cw90);
        assert_eq!((x, y), (0, 319));
        let (x, y) =
            rotated_pointer_to_game(Vec2::new(0.0, 0.0), display, game, RotationPref::None);
        assert_eq!((x, y), (0, 0));
    }
}

#[derive(Clone, Copy)]
enum GizIcon {
    Text(&'static str),
    Function(usize),
    Media(usize),
}
fn paint_giz_icon(p: &egui::Painter, c: Pos2, r: f32, icon: GizIcon) {
    let color = Color32::WHITE;
    let stroke = egui::Stroke::new((r * 0.12).max(1.2), color);
    let line = |a: Vec2, b: Vec2| {
        p.line_segment([c + a * r, c + b * r], stroke);
    };
    let polygon = |points: &[Vec2]| {
        p.add(egui::Shape::convex_polygon(
            points.iter().map(|v| c + *v * r).collect(),
            color,
            egui::Stroke::new(0., color),
        ));
    };
    let arc = |origin: Vec2, radius: f32, start: f32, end: f32| {
        let points = (0..=20)
            .map(|i| {
                let a = start + (end - start) * i as f32 / 20.;
                c + (origin + Vec2::new(a.cos(), a.sin()) * radius) * r
            })
            .collect();
        p.add(egui::Shape::line(points, stroke));
    };
    let pi = std::f32::consts::PI;
    match icon {
        GizIcon::Function(0) => {
            line(Vec2::new(-1., 0.), Vec2::new(0., -0.9));
            line(Vec2::new(0., -0.9), Vec2::new(1., 0.));
            line(Vec2::new(-0.65, -0.2), Vec2::new(-0.65, 0.8));
            line(Vec2::new(0.65, -0.2), Vec2::new(0.65, 0.8));
            line(Vec2::new(-0.65, 0.8), Vec2::new(0.65, 0.8));
        }
        GizIcon::Function(1) => {
            polygon(&[
                Vec2::new(-0.9, -0.3),
                Vec2::new(-0.5, -0.3),
                Vec2::new(0., -0.8),
                Vec2::new(0., 0.8),
                Vec2::new(-0.5, 0.3),
                Vec2::new(-0.9, 0.3),
            ]);
            arc(Vec2::new(-0.1, 0.), 0.65, -0.75, 0.75);
            arc(Vec2::new(-0.1, 0.), 1.05, -0.75, 0.75);
        }
        GizIcon::Function(2) => {
            p.circle_stroke(c, r * 0.45, stroke);
            for i in 0..8 {
                let a = i as f32 * pi / 4.;
                let v = Vec2::new(a.cos(), a.sin());
                line(v * 0.7, v);
            }
        }
        GizIcon::Function(3) => {
            line(Vec2::new(0., -0.25), Vec2::new(0., 0.85));
            line(Vec2::new(-0.4, 0.85), Vec2::new(0.4, 0.85));
            p.circle_filled(c + Vec2::new(0., -0.35) * r, r * 0.12, color);
            for radius in [0.5, 0.9] {
                arc(Vec2::new(0., -0.35), radius, -0.7, 0.7);
                arc(Vec2::new(0., -0.35), radius, pi - 0.7, pi + 0.7);
            }
        }
        GizIcon::Function(_) => {
            arc(Vec2::ZERO, 0.85, -pi / 2. + 0.5, 3. * pi / 2. - 0.5);
            line(Vec2::new(0., -1.), Vec2::new(0., 0.1));
        }
        GizIcon::Media(0) => {
            p.rect_filled(Rect::from_center_size(c, Vec2::splat(r * 1.25)), 1., color);
        }
        GizIcon::Media(n) => {
            let count = if n == 3 { 1 } else { 2 };
            for i in 0..count {
                let x = if count == 1 {
                    -0.25
                } else {
                    -0.55 + i as f32 * 0.85
                };
                let sign = if n == 1 { -1. } else { 1. };
                polygon(&[
                    Vec2::new(sign * (x - 0.35), -0.65),
                    Vec2::new(sign * (x + 0.55), 0.),
                    Vec2::new(sign * (x - 0.35), 0.65),
                ]);
            }
        }
        GizIcon::Text(_) => {}
    }
}
