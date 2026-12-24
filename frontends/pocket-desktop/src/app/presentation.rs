//! Guest frame display, scaling and overlays.
use super::*;
impl PocketLauncher {
    pub(super) fn paint_stylus_pointer(&self, ui: &egui::Ui, rect: Rect) {
        if self.direct_keyboard || self.running_is_gizmondo || !self.stylus.pointer.pointer {
            return;
        }
        let (Some(frame), Some((x, y))) = (
            self.presentation.snapshot.as_ref(),
            self.stylus.pointer.position(),
        ) else {
            return;
        };
        let (x, y) = (f32::from(x), f32::from(y));
        let (w, h) = (frame.width as f32, frame.height as f32);
        let (u, v) = match rotation_turns(self.game_rotation) {
            1 => ((h - 1.0 - y) / h, x / w),
            2 => ((w - 1.0 - x) / w, (h - 1.0 - y) / h),
            3 => (y / h, (w - 1.0 - x) / w),
            _ => (x / w, y / h),
        };
        let point = rect.min + Vec2::new(u * rect.width(), v * rect.height());
        let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
        for (width, color) in [(4.0, Color32::BLACK), (2.0, Color32::WHITE)] {
            painter.line_segment(
                [point - Vec2::new(7.0, 0.0), point + Vec2::new(7.0, 0.0)],
                egui::Stroke::new(width, color),
            );
            painter.line_segment(
                [point - Vec2::new(0.0, 7.0), point + Vec2::new(0.0, 7.0)],
                egui::Stroke::new(width, color),
            );
        }
    }

    pub(super) fn paint_guest_frame(&mut self, ui: &egui::Ui, rect: Rect) {
        if !rect.intersect(ui.clip_rect()).is_positive() {
            let mut capture = self.screenshot.lock().unwrap_or_else(|e| e.into_inner());
            if capture.pending.take().is_some() {
                capture.busy = false;
                capture.completed = Some(Err("game screen is not visible".into()));
            }
            return;
        }
        if let Some(renderer) = self.reconstruction.as_ref() {
            let renderer = std::sync::Arc::clone(renderer);
            let frame_stats = self.presentation.stats.clone();
            let filter = self.upscale_filter.gpu_filter();
            let capture = std::sync::Arc::clone(&self.screenshot);
            let recording = self.recording.clone();
            let video_size = self
                .presentation
                .snapshot
                .as_ref()
                .map(|f| (f.width, f.height))
                .unwrap_or((1, 1));
            let video_turns = rotation_turns(self.game_rotation);
            let ctx = ui.ctx().clone();
            let transform = rotation_transform(self.game_rotation);
            let original = self
                .shader_library
                .tuner
                .as_ref()
                .filter(|t| !t.is_material())
                .map_or(self.shader_library.bypass, |t| t.original);
            ui.painter().add(egui::PaintCallback {
                rect,
                callback: std::sync::Arc::new(eframe::egui_glow::CallbackFn::new(
                    move |info, painter| {
                        let mut renderer = renderer.lock().unwrap_or_else(|e| e.into_inner());
                        renderer.paint_image(painter.gl(), transform, filter, original);
                        if let Some(image_id) = renderer.drawn_image_id() {
                            frame_stats.record_frame(image_id);
                        }
                        drop(renderer);
                        crate::screenshot::capture(
                            painter.gl(),
                            egui::PaintCallbackInfo {
                                viewport: info.viewport,
                                clip_rect: info.clip_rect,
                                pixels_per_point: info.pixels_per_point,
                                screen_size_px: info.screen_size_px,
                            },
                            &capture,
                            &ctx,
                        );
                        crate::recording::capture(
                            painter.gl(),
                            info,
                            &recording,
                            video_size,
                            video_turns,
                        );
                    },
                )),
            });
            self.paint_stylus_pointer(ui, rect);
            self.paint_recording_indicator(ui, rect);
            self.paint_rate_indicators(ui, rect);
            self.ui_system_media(ui.ctx(), rect);
            return;
        }
        if let Some(tex) = self.presentation.texture.as_ref() {
            let uv = rotation_uv(self.game_rotation);
            let mut mesh = Mesh::with_texture(tex.id());
            for (pos, uv) in [
                (rect.left_top(), uv[0]),
                (rect.right_top(), uv[1]),
                (rect.left_bottom(), uv[2]),
                (rect.right_bottom(), uv[3]),
            ] {
                mesh.vertices.push(egui::epaint::Vertex {
                    pos,
                    uv,
                    color: Color32::WHITE,
                });
            }
            mesh.indices.extend_from_slice(&[0, 1, 2, 2, 1, 3]);
            ui.painter().add(egui::Shape::mesh(mesh));
            {
                let frame_stats = self.presentation.stats.clone();
                let image_id = self.presentation.uploaded_image_id;
                let capture = std::sync::Arc::clone(&self.screenshot);
                let recording = self.recording.clone();
                let video_size = self
                    .presentation
                    .snapshot
                    .as_ref()
                    .map(|f| (f.width, f.height))
                    .unwrap_or((1, 1));
                let video_turns = rotation_turns(self.game_rotation);
                let ctx = ui.ctx().clone();
                ui.painter().add(egui::PaintCallback {
                    rect,
                    callback: std::sync::Arc::new(eframe::egui_glow::CallbackFn::new(
                        move |info, painter| {
                            if let Some(image_id) = image_id {
                                frame_stats.record_frame(image_id);
                            }
                            crate::screenshot::capture(
                                painter.gl(),
                                egui::PaintCallbackInfo {
                                    viewport: info.viewport,
                                    clip_rect: info.clip_rect,
                                    pixels_per_point: info.pixels_per_point,
                                    screen_size_px: info.screen_size_px,
                                },
                                &capture,
                                &ctx,
                            );
                            crate::recording::capture(
                                painter.gl(),
                                info,
                                &recording,
                                video_size,
                                video_turns,
                            );
                        },
                    )),
                });
            }
        }
        self.paint_stylus_pointer(ui, rect);
        self.paint_recording_indicator(ui, rect);
        self.paint_rate_indicators(ui, rect);
        self.ui_system_media(ui.ctx(), rect);
    }

    /// Host overlay: use the actual displayed image bounds, including rotation
    /// and internal GLES resolution. Captures above keep the original image.
    pub(super) fn paint_rate_indicators(&mut self, ui: &egui::Ui, rect: Rect) {
        let config = self.library.config();
        if config.show_cpu_gpu && self.running_game.is_some() {
            let usage = self
                .host_usage
                .get_or_insert_with(crate::host_usage::Monitor::start);
            Self::paint_rate_badge(ui, rect, usage.label(), egui::Align::LEFT);
            ui.ctx().request_repaint_after(Duration::from_secs(1));
        } else {
            self.host_usage = None;
        }
        if config.show_ips {
            let Some(frame) = &self.presentation.snapshot else {
                return;
            };
            let now = Instant::now();
            let interval = Duration::from_secs(1);
            if self
                .presentation
                .rate_badge
                .as_ref()
                .is_none_or(|(sampled_at, _)| now.duration_since(*sampled_at) >= interval)
            {
                let ips = frame.presentation_stats.ips().unwrap_or(0.0);
                let fps = config
                    .show_fps
                    .then(|| self.presentation.stats.current_fps());
                let text = match fps {
                    Some(fps) => format!("{fps:.0} FPS / {ips:.0} IPS"),
                    None => format!("{ips:.0} IPS"),
                };
                self.presentation.rate_badge = Some((now, text));
            }
            if let Some((sampled_at, text)) = &self.presentation.rate_badge {
                Self::paint_rate_badge(ui, rect, text.clone(), egui::Align::RIGHT);
                ui.ctx()
                    .request_repaint_after(interval - now.duration_since(*sampled_at));
            }
        } else if config.show_fps {
            Self::paint_rate_badge(
                ui,
                rect,
                format!("{:.1} FPS", self.presentation.stats.current_fps()),
                egui::Align::RIGHT,
            );
        }
    }

    pub(super) fn paint_rate_badge(ui: &egui::Ui, rect: Rect, text: String, align: egui::Align) {
        let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
        let galley = painter.layout_no_wrap(
            text,
            egui::FontId::proportional(13.0),
            Color32::from_white_alpha(220),
        );
        let size = galley.size() + Vec2::new(10.0, 6.0);
        let origin = align
            .align_size_within_range(size.x, rect.shrink(6.0).x_range())
            .min;
        let origin = egui::pos2(origin, rect.top() + 6.0);
        let badge = Rect::from_min_size(origin, size);
        painter.rect_filled(badge, 3.0, Color32::from_black_alpha(115));
        painter.galley(badge.min + Vec2::new(5.0, 3.0), galley, Color32::WHITE);
    }

    // Painted after the framebuffer capture callbacks: visible locally only.
    pub(super) fn paint_recording_indicator(&self, ui: &egui::Ui, rect: Rect) {
        if !self
            .recording
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active()
        {
            return;
        }
        let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
        let offset = if self.library.config().show_cpu_gpu {
            3.0 * ui.fonts(|f| f.row_height(&egui::FontId::proportional(13.0))) + 6.0
        } else {
            0.0
        };
        let origin = rect.left_top() + Vec2::new(14.0, 14.0 + offset);
        if ui.ctx().input(|i| i.time).rem_euclid(1.0) < 0.5 {
            painter.circle_filled(origin, 5.0, Color32::from_rgb(255, 45, 45));
        }
        let text = origin + Vec2::new(12.0, 0.0);
        let font = egui::FontId::proportional(15.0);
        painter.text(
            text + Vec2::new(1.0, 1.0),
            egui::Align2::LEFT_CENTER,
            "REC",
            font.clone(),
            Color32::BLACK,
        );
        painter.text(
            text,
            egui::Align2::LEFT_CENTER,
            "REC",
            font,
            Color32::from_rgb(255, 70, 70),
        );
        ui.ctx().request_repaint_after(Duration::from_millis(100));
    }

    pub(super) fn paint_game_loading(&mut self, ui: &egui::Ui, screen: Rect) {
        if self.running_game.is_none() || !screen.is_positive() {
            return;
        }
        let painter = ui
            .painter()
            .with_clip_rect(screen.intersect(ui.clip_rect()));
        painter.rect_filled(screen, 0.0, Color32::BLACK);
        let logo = self.loading_logo.get_or_insert_with(|| {
            let image = image::load_from_memory(include_bytes!("../../assets/pockethle_logo.png"))
                .expect("embedded PocketHLE-Reborn logo is valid")
                .into_rgba8();
            let size = [image.width() as usize, image.height() as usize];
            ui.ctx().load_texture(
                "game_loading_logo",
                egui::ColorImage::from_rgba_unmultiplied(size, image.as_raw()),
                egui::TextureOptions::LINEAR,
            )
        });
        let size = (screen.width().min(screen.height()) * 0.22).min(44.0);
        let caption = painter.layout_no_wrap(
            "Loading...".into(),
            egui::FontId::proportional(12.0),
            Color32::from_gray(180),
        );
        let gap = 8.0;
        let top = screen.center().y - (size + gap + caption.size().y) * 0.5;
        let logo_rect = Rect::from_center_size(
            Pos2::new(screen.center().x, top + size * 0.5),
            Vec2::splat(size),
        );
        painter.image(
            logo.id(),
            logo_rect,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            Color32::WHITE,
        );
        painter.galley(
            Pos2::new(
                screen.center().x - caption.size().x * 0.5,
                logo_rect.bottom() + gap,
            ),
            caption,
            Color32::from_gray(180),
        );
    }

    pub(super) fn gizmondo_presentation_size(&self, frame: &FrameSnapshot) -> [u32; 2] {
        let mut size = pocket_core::winceapi::gles::gizmondo_presentation_size(
            self.running_gizmondo_presentation_policy,
            [frame.width, frame.height],
            [frame.texture_width, frame.texture_height],
        );
        if self.game_rotation.is_quarter_turn() {
            size.swap(0, 1);
        }
        size
    }
}
