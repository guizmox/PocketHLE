use super::*;
#[derive(Default)]
pub(in crate::app) struct FramePresentation {
    snapshot: Option<FrameSnapshot>,
    texture: Option<egui::TextureHandle>,
    uploaded_image_id: Option<u64>,
    status: Option<String>,
    rate_badge: Option<(Instant, String)>,
    stats: FrameStats,
}
impl FramePresentation {
    pub(in crate::app) fn begin(&mut self) {
        self.release_image();
        self.status = None;
        self.stats.reset();
        self.rate_badge = None;
    }
    fn release_image(&mut self) {
        self.snapshot = None;
        self.texture = None;
        self.uploaded_image_id = None;
    }

    /// Texture scaling does not change the guest coordinate system.
    pub(in crate::app) fn requires_input_release(&self, next: &FrameSnapshot) -> bool {
        match self.frame() {
            None => next.text_input,
            Some(old) => {
                (old.width, old.height) != (next.width, next.height)
                    || (next.text_input && !old.text_input)
            }
        }
    }
    pub(in crate::app) fn retain_frame(&mut self, frame: &FrameSnapshot) {
        self.snapshot = Some(frame.clone());
    }
    pub(in crate::app) fn refresh(
        &mut self,
        ctx: &egui::Context,
        frame: &FrameSnapshot,
        filter: UpscaleFilter,
        renderer: Option<&std::sync::Arc<std::sync::Mutex<crate::reconstruction::Reconstruction>>>,
    ) {
        let smooth_scale = !matches!(filter, UpscaleFilter::None | UpscaleFilter::Nearest);
        if let Some(renderer) = renderer {
            renderer
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .queue(frame, filter.gpu_filter());

            if self.texture.is_none() {
                self.texture = Some(ctx.load_texture(
                    "pockethle-frame-ready",
                    egui::ColorImage::new([1, 1], Color32::BLACK),
                    egui::TextureOptions::NEAREST,
                ));
            }
            return;
        }

        let factor = if smooth_scale { 2 } else { 1 };
        let source = match filtered_snapshot_image(frame, factor, filter.image_filter()) {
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
        let options = if smooth_scale {
            egui::TextureOptions::LINEAR
        } else {
            egui::TextureOptions::NEAREST
        };
        if let Some(tex) = self.texture.as_mut() {
            tex.set(img, options);
        } else {
            self.texture = Some(ctx.load_texture("pockethle-fb", img, options));
        }
        self.uploaded_image_id = Some(frame.image_id);
    }

    pub(in crate::app) fn frame(&self) -> Option<&FrameSnapshot> {
        self.snapshot.as_ref()
    }
    pub(in crate::app) fn texture(&self) -> Option<&egui::TextureHandle> {
        self.texture.as_ref()
    }
    pub(in crate::app) fn stats(&self) -> FrameStats {
        self.stats.clone()
    }
    pub(in crate::app) fn uploaded_image_id(&self) -> Option<u64> {
        self.uploaded_image_id
    }
    pub(in crate::app) fn summary(&self) -> &str {
        self.status.as_deref().unwrap_or_default()
    }
    pub(in crate::app) fn finish(&mut self, summary: String) {
        self.release_image();
        self.status = Some(summary);
    }
    pub(in crate::app) fn paint_rates(
        &mut self,
        ui: &egui::Ui,
        rect: Rect,
        config: &LauncherConfig,
    ) {
        if config.show_ips {
            let Some(frame) = &self.snapshot else {
                return;
            };
            let now = Instant::now();
            let interval = Duration::from_secs(1);
            if self
                .rate_badge
                .as_ref()
                .is_none_or(|(sampled_at, _)| now.duration_since(*sampled_at) >= interval)
            {
                let ips = frame.presentation_stats.ips().unwrap_or(0.0);
                let fps = config.show_fps.then(|| self.stats.current_fps());
                let text = match fps {
                    Some(fps) => format!("{fps:.0} FPS / {ips:.0} IPS"),
                    None => format!("{ips:.0} IPS"),
                };
                self.rate_badge = Some((now, text));
            }
            if let Some((sampled_at, text)) = &self.rate_badge {
                Self::paint_rate_badge(ui, rect, text.clone(), egui::Align::RIGHT);
                ui.ctx()
                    .request_repaint_after(interval - now.duration_since(*sampled_at));
            }
        } else if config.show_fps {
            Self::paint_rate_badge(
                ui,
                rect,
                format!("{:.1} FPS", self.stats.current_fps()),
                egui::Align::RIGHT,
            );
        }
    }

    pub(in crate::app) fn paint_rate_badge(
        ui: &egui::Ui,
        rect: Rect,
        text: String,
        align: egui::Align,
    ) {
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
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retirement_preserves_summary_until_the_next_launch() {
        let mut frame = FramePresentation {
            uploaded_image_id: Some(12),
            ..Default::default()
        };
        frame.finish("done".into());
        assert_eq!(frame.uploaded_image_id, None);
        assert_eq!(frame.status.as_deref(), Some("done"));
        frame.begin();
        assert!(frame.status.is_none());
    }
}
