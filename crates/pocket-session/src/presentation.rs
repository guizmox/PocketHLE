//! Native frame publication. The runners own transport, pixel formats and UI delivery.
//! Only a due image may trigger GPU acquisition or CPU readback.
mod publish;
pub use publish::{FramePoll, Target, ANDROID_FRAME_INTERVAL, IMPLICIT_FRAME_INTERVAL};

use pocket_core::{
    kernel::{framebuffer::deferred::DeferredFramebuffer, FrameAction, Framebuffer, KernelState},
    winceapi::gles::SharedFrame,
};
use std::{sync::atomic::Ordering, time::Instant};

#[derive(Default)]
pub struct FrameHistory {
    pub last_frame: u64,
    pub last_completed: u64,
    pub last_emit_at: Option<Instant>,
    overlay: u64,
    visible: bool,
}

/// A due slot borrows its history until capture has succeeded or been skipped.
pub struct DueFrame<'a> {
    history: &'a mut FrameHistory,
    counter: u64,
    overlay: u64,
    completed: u64,
    phase: Instant,
}

pub enum Source<'a> {
    Shared(&'a DeferredFramebuffer, SharedFrame),
    Cpu(&'a Framebuffer),
}

#[derive(Clone, Copy)]
pub enum Display {
    Desktop,
    Android { forced_refresh: bool },
}

impl Display {
    fn forced_refresh(self) -> bool {
        matches!(
            self,
            Self::Android {
                forced_refresh: true
            }
        )
    }

    /// Taking the shared window frame consumes it. Check all CPU-only
    /// presentation paths first, including Android's one-shot refresh.
    pub fn shared_frame(self, state: &KernelState, export: bool) -> Option<SharedFrame> {
        if self.forced_refresh() || !export || state.framebuffer.has_system_video() {
            return None;
        }
        if state.requires_cpu_presentation_overlay() {
            if matches!(self, Self::Desktop) {
                log_overlay_once(state);
            }
            return None;
        }
        pocket_core::winceapi::gles::take_shared_window_frame(&state.framebuffer)
    }
}

fn log_overlay_once(state: &KernelState) {
    // These overlays bypass shared-frame acquisition, so
    // the GLES handoff diagnostics cannot explain them.
    static SEEN: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
    let (reason, bit) = if state.shell_keyboard.visible() {
        ("shell_keyboard_visible", 1)
    } else if state.presentation_menu_handle().is_some() {
        ("shell_menu_visible", 2)
    } else {
        ("window_overlay_visible", 4)
    };
    if SEEN.fetch_or(bit, Ordering::Relaxed) & bit == 0 {
        log::info!("SHARED_HANDOFF=CPU reason={reason} (first occurrence this process)");
    }
}

impl FrameHistory {
    pub fn has_image(&self) -> bool {
        self.visible
    }

    /// Android reattaches to the same overlay on checkpoint resume.
    pub fn reset_preserving_overlay(&mut self) {
        *self = Self {
            overlay: self.overlay,
            ..Self::default()
        };
    }

    pub fn due(
        &mut self,
        counter: u64,
        overlay: u64,
        completed: u64,
        refresh: bool,
        schedule: impl FnOnce(Option<Instant>, bool) -> Option<Instant>,
    ) -> Option<DueFrame<'_>> {
        if counter == self.last_frame && overlay == self.overlay && !refresh {
            // An unchanged GXEndDraw must not accelerate a later GDI draw.
            self.last_completed = completed;
            return None;
        }
        let phase = schedule(self.last_emit_at, completed != self.last_completed)?;
        Some(DueFrame {
            history: self,
            counter,
            overlay,
            completed,
            phase,
        })
    }
}

impl DueFrame<'_> {
    fn commit(&mut self, visible: bool) {
        *self.history = FrameHistory {
            last_frame: self.counter,
            last_completed: self.completed,
            last_emit_at: Some(self.phase),
            overlay: self.overlay,
            visible,
        };
    }

    pub fn capture<T>(
        mut self,
        state: &mut KernelState,
        display: Display,
        shared: Option<SharedFrame>,
        snapshot: impl FnOnce(Source<'_>) -> Result<T, String>,
    ) -> Result<Option<T>, String> {
        if let Some(shared) = shared {
            // Never scan a GPU image for black pixels. Black clears are valid.
            let frame = snapshot(Source::Shared(&state.framebuffer, shared))
                .map_err(|error| format!("GPU snapshot failed: {error}"))?;
            self.commit(true);
            return Ok(Some(frame));
        }

        let black = state
            .framebuffer
            .cpu()
            .map_err(|error| format!("framebuffer read failed: {error}"))?
            .is_all_black();
        if black
            && self.history.visible
            && !state.framebuffer.has_system_video()
            && !display.forced_refresh()
            && !state.requires_cpu_presentation_overlay()
        {
            return Ok(None);
        }

        let changed = self.counter != self.history.last_frame;
        // Android records raw visibility before composition. Desktop records
        // delivery of any accepted image, even the first black frame.
        if matches!(display, Display::Android { .. }) {
            self.commit(!black);
        }
        if !state.display_sync.explicit_present() && changed {
            state.framebuffer.observe_ips();
        }
        let presentation = state
            .presentation_framebuffer()
            .map_err(|error| format!("presentation read failed: {error}"))?;
        let frame = snapshot(Source::Cpu(&presentation))?;
        if matches!(display, Display::Desktop) {
            self.commit(true);
        }
        Ok(Some(frame))
    }
}

/// Keep user stops separate from a failed readback or compositor error.
pub fn fail(
    state: &mut KernelState,
    runtime_error: &mut Option<String>,
    error: String,
) -> FrameAction {
    *runtime_error = Some(error);
    state.should_stop = true;
    FrameAction::Stop
}

pub fn next_action(state: &mut KernelState, stop: bool, foreground: bool) -> FrameAction {
    if stop {
        state.should_stop = true;
        FrameAction::Stop
    } else if foreground {
        FrameAction::Continue
    } else {
        FrameAction::ContinueInBackground
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pocket_core::kernel::{
        framebuffer::deferred::{CpuPixelSource, MaterializedPixels},
        test_support::fresh_kernel,
    };
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    fn now(_: Option<Instant>, _: bool) -> Option<Instant> {
        Some(Instant::now())
    }

    #[test]
    fn unchanged_present_does_not_promote_a_later_dirty_draw() {
        let mut frames = FrameHistory::default();
        assert!(frames
            .due(0, 0, 1, false, |_, _| panic!("idle frame scheduled"))
            .is_none());
        assert!(frames
            .due(1, 0, 1, false, |_, explicit| {
                assert!(!explicit);
                None
            })
            .is_none());
        assert_eq!(frames.last_completed, 1);
    }

    #[test]
    fn throttled_change_is_still_explicit_on_retry() {
        let mut frames = FrameHistory::default();
        for _ in 0..2 {
            assert!(frames
                .due(2, 1, 1, false, |last, explicit| {
                    assert!(explicit);
                    assert!(last.is_none());
                    None
                })
                .is_none());
        }
        assert_eq!(frames.last_frame, 0);
        assert_eq!(frames.last_completed, 0);
    }

    #[test]
    fn overlay_and_refresh_each_schedule_without_new_guest_pixels() {
        let mut frames = FrameHistory::default();
        assert!(frames.due(0, 1, 0, false, now).is_some());
        assert!(frames.due(0, 0, 0, true, now).is_some());
        assert!(frames.due(0, 0, 0, false, now).is_none());
    }

    #[test]
    fn checkpoint_reset_keeps_only_the_overlay() {
        let mut frames = FrameHistory {
            last_frame: 4,
            last_completed: 3,
            overlay: 5,
            last_emit_at: Some(Instant::now()),
            visible: true,
        };
        frames.reset_preserving_overlay();
        assert!(!frames.has_image());
        assert!(frames.last_emit_at.is_none());
        assert_eq!(frames.last_completed, 0);
        assert!(frames.due(0, 5, 0, false, now).is_none());
    }

    fn cpu(
        frames: &mut FrameHistory,
        state: &mut KernelState,
        counter: u64,
        display: Display,
    ) -> Result<Option<()>, String> {
        frames
            .due(counter, 0, 0, false, now)
            .unwrap()
            .capture(state, display, None, |source| {
                assert!(matches!(source, Source::Cpu(_)));
                Ok(())
            })
    }

    #[test]
    fn first_black_image_counts_as_visible_only_on_desktop() {
        let mut state = fresh_kernel();
        state.framebuffer.resize(3, 2);
        state.framebuffer.fill(0);
        for (display, visible) in [
            (Display::Desktop, true),
            (
                Display::Android {
                    forced_refresh: false,
                },
                false,
            ),
        ] {
            let mut frames = FrameHistory::default();
            assert_eq!(cpu(&mut frames, &mut state, 1, display), Ok(Some(())));
            assert_eq!(frames.has_image(), visible);
        }
    }

    #[test]
    fn black_clear_remains_pending_until_android_forces_refresh() {
        let mut state = fresh_kernel();
        state.framebuffer.resize(3, 2);
        let mut frames = FrameHistory::default();
        let normal = Display::Android {
            forced_refresh: false,
        };
        state.framebuffer.fill(0xf800);
        assert_eq!(cpu(&mut frames, &mut state, 1, normal), Ok(Some(())));
        state.framebuffer.fill(0);
        assert_eq!(cpu(&mut frames, &mut state, 2, normal), Ok(None));
        assert_eq!(frames.last_frame, 1);
        assert!(frames.has_image());
        assert_eq!(
            cpu(
                &mut frames,
                &mut state,
                2,
                Display::Android {
                    forced_refresh: true
                }
            ),
            Ok(Some(()))
        );
        assert!(!frames.has_image());
    }

    #[derive(Debug, Default)]
    struct FailingImage(AtomicUsize);
    impl CpuPixelSource for FailingImage {
        fn logical_size(&self) -> (u32, u32) {
            (3, 2)
        }
        fn native_size(&self) -> (u32, u32) {
            (3, 2)
        }
        fn materialize(&self) -> Result<MaterializedPixels, String> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Err("read failure".into())
        }
    }

    #[test]
    fn throttling_avoids_readback_and_failed_read_does_not_consume_the_slot() {
        let mut state = fresh_kernel();
        state.framebuffer.resize(3, 2);
        let source = Arc::new(FailingImage::default());
        state.framebuffer.publish_gpu(source.clone()).unwrap();
        let mut frames = FrameHistory::default();
        assert!(frames.due(1, 0, 0, false, |_, _| None).is_none());
        assert_eq!(source.0.load(Ordering::Relaxed), 0);
        for attempt in 1..=2 {
            assert!(cpu(&mut frames, &mut state, 1, Display::Desktop)
                .unwrap_err()
                .contains("read failure"));
            assert_eq!(source.0.load(Ordering::Relaxed), attempt);
            assert!(!state.framebuffer.cpu_resident());
            assert!(frames.last_emit_at.is_none());
        }
    }

    #[test]
    fn stop_takes_priority_over_background_yield() {
        let mut state = fresh_kernel();
        assert!(matches!(
            next_action(&mut state, false, false),
            FrameAction::ContinueInBackground
        ));
        assert!(matches!(
            next_action(&mut state, false, true),
            FrameAction::Continue
        ));
        assert!(!state.should_stop);
        assert!(matches!(
            next_action(&mut state, true, false),
            FrameAction::Stop
        ));
        assert!(state.should_stop);
    }
}
