//! Launcher settings screens and the widgets shared with per-game settings.
use super::*;
pub(super) fn ui_graphics_settings(ui: &mut egui::Ui, draft: &mut LauncherConfig) {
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
                    ).on_hover_text("When unchecked, only 320×240 and 240×320 are scaled. Historical processor profiles always use Native. Applies on next launch.");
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
pub(super) fn ui_recording_settings(ui: &mut egui::Ui, draft: &mut LauncherConfig) {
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
pub(super) fn ui_diagnostics_settings(ui: &mut egui::Ui, draft: &mut LauncherConfig) {
    ui.add_space(10.0);
    ui.separator();
    ui.heading("Diagnostics");
    egui::Grid::new("emulator_diagnostics")
        .num_columns(2)
        .spacing(Vec2::new(12.0, 8.0))
        .show(ui, |ui| {
            ui.label("Verbosity (0..3)");
            crate::controller_ui::slider(ui, egui::Slider::new(&mut draft.verbosity, 0..=3));
            ui.end_row();
        });
    ui.add_space(12.0);
}
pub(super) fn game_identity_grid(ui: &mut egui::Ui, draft: &mut GameSettings, is_windows_ce: bool) {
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
/// Return the active profile without changing stored options for unsupported executables.
pub(super) fn processor_profile(
    ui: &mut egui::Ui,
    display: Option<DisplayChoices>,
    selected: &mut PocketPcProfile,
) -> PocketPcProfile {
    if !display.is_some_and(|choices| choices.supports_arm_profile) {
        return PocketPcProfile::default();
    }
    ui.label("Processor profile");
    crate::controller_ui::ComboBox::from_id_source("pocketpc_profile")
        .selected_text(selected.label())
        .show_ui(ui, |ui| {
            for profile in PocketPcProfile::all() {
                crate::controller_ui::selectable_value(ui, selected, profile, profile.label());
            }
        });
    ui.add(egui::Label::new(selected.description()).wrap(true));
    *selected
}

pub(super) fn gpu_driver(ui: &mut egui::Ui, selected: &mut GpuCompatibilityProfile) {
    crate::controller_ui::ComboBox::from_id_source("game_gpu_compatibility_profile")
        .selected_text(selected.label())
        .show_ui(ui, |ui| {
            for profile in GpuCompatibilityProfile::ALL {
                crate::controller_ui::selectable_value(ui, selected, profile, profile.label());
            }
        })
        .response
        .on_hover_text("Choose the GPU targeted by this game. Generic OpenGL ES 2.0 uses the host GPU for OpenGL ES 2.0.");
}

pub(super) fn game_graphics_grid(
    library: &Library,
    ui: &mut egui::Ui,
    draft: &mut GameSettings,
    display: Option<DisplayChoices>,
    profile: PocketPcProfile,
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
                    if let Some(choices) = display {
                        compatibility_display(ui, choices, &mut draft.screen);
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
                draft.frame_rate_limit = frame_rate_slider(ui, draft.frame_rate_limit, Some(library.config().frame_rate_limit));
                ui.end_row();
                ui.label("");
                ui.vertical(|ui| {
                    ui.set_max_width(380.0);
                    ui.add(egui::Label::new("Maximum game FPS, or Unlimited. Emulator default inherits the global limit. Restart the game to apply.").wrap(true))
                        .on_hover_text("Caps completed GDI, GAPI, DirectDraw and OpenGL ES presentations, not video recording FPS. Intermediate updates may be coalesced. A cap does not speed up a slow game.");
                });
                ui.end_row();
                let graphics = display.as_ref().map(|choices| choices.graphics).unwrap_or_default();
                let show_gles = !is_gizmondo && (is_windows_ce || graphics.gles) && profile.has_3d();
                if show_gles && profile.allows_driver_choice() {
                    ui.label("GPU compatibility profile");
                    gpu_driver(ui, &mut draft.gpu_compatibility_profile);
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
pub(super) fn game_controls_grid(
    grid: &mut GridSession,
    stylus: &mut StylusInput,
    navigation: &mut crate::controller_ui::Navigation,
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
                crate::controller_ui::slider(ui, egui::Slider::new(&mut sensitivity, 0..=3).integer().custom_formatter(|value, _| pocket_library::AccelerometerArrows::ALL[value.round().clamp(0.0, 3.0) as usize].label().to_owned()))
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
                                            grid.confirm_launch();
                                        }
                                        if crate::controller_ui::button(ui, "View Grid").clicked() {
                                            grid.show_preview(true);
                                        }
                                    });
                                }
                                ControlsMode::Zones => {
                                    if crate::controller_ui::button(ui, "Test controls…").clicked() {
                                        let (width, height) = draft.screen.size();
                                        let portrait = (height > width) ^ draft.rotation.is_quarter_turn();
                                        navigation.stop_repeat();
                                        stylus.open_editor(StylusEditor::new(true, portrait));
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

impl PocketLauncher {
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

    pub(super) fn ui_settings(&mut self, ui: &mut egui::Ui) {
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
            ui.horizontal_wrapped(|ui| {
                ui.heading("Platforms");
                for (page, label) in frontend_choices::PLATFORMS {
                    crate::controller_ui::selectable_value(ui, &mut self.screen, page, label);
                }
                if crate::controller_ui::button(ui, "Hardware profiles").clicked() {
                    self.profile_manager =
                        Some(profile_manager::Manager::open(self.library.root()));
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
        crate::controller_ui::checkbox(ui, &mut draft.gizmondo_real_speed, "Gizmondo Real Hardware Speed Emulation");
        ui.add(egui::Label::new("Use the Gizmondo hardware profile at native resolution on next launch. Default hardware: 400 MHz S3C2440 CPU and GoForce 4500 GPU.").wrap(true));
        } else if pocketpc {
        egui::Grid::new("pocketpc_options_grid").num_columns(2).show(ui, |ui| {
                ui.label("Tilt input (accelerometer)");
                crate::controller_ui::ComboBox::from_id_source("pocketpc_tilt_input")
                    .selected_text(draft.pocketpc_tilt_input.label())
                    .show_ui(ui, |ui| {
                        for mode in TiltInput::ALL {
                            crate::controller_ui::selectable_value(ui, &mut draft.pocketpc_tilt_input, mode, mode.label());
                        }
                    })
                    .response
                    .on_hover_text("Default for PocketPC/WinMobile games. Simulated tilt uses direction buttons or the left stick. Applies on the next launch.");
                ui.end_row();
        });
        } else {
ui_graphics_settings(ui,&mut draft);
ui_recording_settings(ui,&mut draft);
self.ui_misc_settings(ui,&mut draft);
ui_diagnostics_settings(ui,&mut draft);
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
            self.grid.show_preview(false);
            self.stylus.close_editor();
            self.screen = if self.running_game.is_some() {
                Screen::Run
            } else {
                Screen::Library
            };
        } else {
            self.config_draft = Some(draft);
        }
    }
}
