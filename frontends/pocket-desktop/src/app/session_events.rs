//! Session shutdown, snapshot completion and live output from the active worker.
use super::*;

impl PocketLauncher {
    pub(super) fn install_frame_waker(&mut self, ctx: &egui::Context) {
        if let Some(rx) = self.frame_rx.as_ref() {
            let native_wake = ctx.data(|data| {
                data.get_temp::<std::sync::Arc<dyn Fn() + Send + Sync>>(egui::Id::new(
                    "pockethle.native_image_wake",
                ))
            });
            let ctx = ctx.clone();
            rx.set_waker_once(std::sync::Arc::new(move || {
                if let Some(wake) = native_wake.as_ref() {
                    wake();
                } else {
                    ctx.request_repaint();
                }
            }));
        }
    }

    pub(super) fn finish_run(
        &mut self,
        ctx: &egui::Context,
        outcome: RunOutcome,
        diagnostic: Option<pocket_library::session_diagnostic::Diagnostic>,
    ) {
        self.diagnostic_can_resume = false;
        if let Some(worker) = self.run_thread.take() {
            let _ = worker.join();
        }
        if self.shader_library.tuner.take().is_some() {
            self.shader_library.draft = None;
        }
        self.last_frame_status = Some(outcome.summary.clone());
        // A finished game's final image is not displayed in the
        // library. Drop it and all UI-held sources before retirement.
        drop(outcome.framebuffer);
        self.last_frame_snapshot = None;
        self.last_frame_texture = None;
        self.uploaded_image_id = None;
        if let Some(renderer) = self.reconstruction.as_ref() {
            renderer
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .end_session();
        }
        self.status = outcome.summary;
        self.frame_rx = None;
        self.input_tx = None;
        self.shader_library.inspector.end_capture();
        self.system_media = SystemMediaView::default();
        self.release_all_keys();
        self.pointer_down_at = None;
        self.right_pointer_down_at = None;
        self.running_game = None;
        self.host_usage = None;
        self.upscale_filter = UpscaleFilter::None;
        self.restoring_snapshot = false;
        if self.game_viewport_active && self.pending_run.is_none() {
            if let Some(diagnostic) = diagnostic {
                self.screen = Screen::Run;
                self.run_diagnostic = Some((diagnostic, false));
                ctx.request_repaint();
            } else {
                self.return_to_library(ctx);
            }
        }
    }

    pub(super) fn poll_snapshot_replies(&mut self, ctx: &egui::Context) {
        let retry = || ctx.request_repaint_after(Duration::from_millis(100));
        #[cfg(feature = "unicorn")]
        if let Some((game, result)) = PendingReply::poll(
            &mut self.snapshot_preflight,
            "Snapshot verification was interrupted",
            retry,
        ) {
            match result {
                Ok(Some(prepared)) => {
                    self.runner.stage_restore(game.id.clone(), prepared);
                    self.spawn_run_selected_with_snapshot(&game, true);
                }
                Ok(None) => self.status.clear(),
                Err(error) => self.show_snapshot_error(true, error),
            }
        }
        if let Some((game_id, result)) = PendingReply::poll(
            &mut self.snapshot_result,
            "Snapshot capture was interrupted",
            retry,
        ) {
            match result {
                Ok(timestamp) => {
                    if let Some(slot) = self.snapshot_slot.as_mut() {
                        if slot.game_id == game_id {
                            slot.timestamp = Some(timestamp);
                        }
                    }
                    self.status = format!(
                        "Snapshot saved {}",
                        pocket_library::snapshot_slot::format_timestamp(timestamp)
                    );
                }
                Err(error) => self.show_snapshot_error(false, error),
            }
        }
    }

    pub(super) fn start_queued_game(&mut self) {
        // A second game may be selected while the first worker is still
        // stopping. Wait for its completion event before replacing channels
        // or accepting a final snapshot under the new game's identity.
        if self.running_game.is_none() {
            if let Some((game, restore_snapshot)) = self.pending_run.take() {
                self.spawn_run_selected_with_snapshot(&game, restore_snapshot);
            }
        }
    }

    pub(super) fn poll_session_output(&mut self, ctx: &egui::Context) {
        // The producer replaces obsolete images. Never chase a fast producer.
        let latest = self.frame_rx.as_ref().and_then(|rx| rx.try_recv().ok());
        self.poll_dependency_notice(ctx);
        self.poll_gps_notices();
        if let Some(frame) = latest {
            if self.pending_run.is_none() {
                self.restoring_snapshot = false;
            }
            self.upload_frame_texture(ctx, &frame);
        }
    }

    fn poll_dependency_notice(&mut self, ctx: &egui::Context) {
        if self.dependency_notice.is_none() {
            if let Some(rx) = &self.dependency_notice_rx {
                if let Ok(message) = rx.try_recv() {
                    self.dependency_notice = Some(message);
                }
            }
        }
        if let Some(message) = self.dependency_notice.clone() {
            egui::Window::new("PocketPC dependency")
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .collapsible(false)
                .resizable(true)
                .show(ctx, |ui| {
                    ui.label(message);
                    if crate::controller_ui::button(ui, "OK").clicked() {
                        self.dependency_notice = None;
                    }
                });
        }
    }

    fn poll_gps_notices(&mut self) {
        if let Some(rx) = &self.gps_notice_rx {
            while let Ok((lat, lon)) = rx.try_recv() {
                self.gps_notice = Some((
                    format!(
                        "Fake GPS position refreshed!\nLatitude: {lat:.6}\nLongitude: {lon:.6}"
                    ),
                    Instant::now() + Duration::from_secs(3),
                ));
            }
        }
    }
}
