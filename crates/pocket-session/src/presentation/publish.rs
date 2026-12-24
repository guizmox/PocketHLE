//! Native frame scheduling and delivery. A poll borrows one runner for one tick.
use super::{fail, next_action, Display, FrameHistory, Source};
use crate::pacing::presentation_phase;
use pocket_core::kernel::{FrameAction, KernelState};
use std::{
    sync::atomic::{AtomicBool, AtomicU32, Ordering},
    time::{Duration, Instant},
};

/// Bound intermediate GDI draws even when explicit presents are uncapped.
pub const IMPLICIT_FRAME_INTERVAL: Duration = Duration::from_nanos(1_000_000_000 / 60);
pub const ANDROID_FRAME_INTERVAL: Duration = Duration::from_millis(16);

pub enum Target<'a> {
    Desktop {
        interval: Option<Duration>,
    },
    Android {
        refresh: Option<&'a AtomicBool>,
        export: Option<&'a AtomicBool>,
        last_shared: &'a mut Option<bool>,
    },
}

impl Target<'_> {
    fn interval(&self, explicit: bool) -> Option<Duration> {
        match self {
            Self::Desktop { interval } => {
                interval.or_else(|| (!explicit).then_some(IMPLICIT_FRAME_INTERVAL))
            }
            Self::Android { .. } => Some(ANDROID_FRAME_INTERVAL),
        }
    }

    /// Only a due frame may consume a refresh or acquire the shared image.
    fn acquire(
        self,
        state: &KernelState,
    ) -> (Display, Option<pocket_core::winceapi::gles::SharedFrame>) {
        match self {
            Self::Desktop { .. } => (Display::Desktop, Display::Desktop.shared_frame(state, true)),
            Self::Android {
                refresh,
                export,
                last_shared,
            } => {
                let display = Display::Android {
                    forced_refresh: refresh.is_some_and(|flag| flag.swap(false, Ordering::AcqRel)),
                };
                let shared = display.shared_frame(
                    state,
                    export.is_some_and(|flag| flag.load(Ordering::Acquire)),
                );
                let current = shared.is_some();
                if *last_shared != Some(current) {
                    log::info!(
                        "PRESENTATION={} (Android)",
                        if current { "GPU_SHARED" } else { "CPU_UPLOAD" }
                    );
                    *last_shared = Some(current);
                }
                (display, shared)
            }
        }
    }
}

pub struct FramePoll<'a> {
    pub history: &'a mut FrameHistory,
    pub runtime_error: &'a mut Option<String>,
    pub foreground: &'a AtomicU32,
    pub pid: u32,
    pub stop_requested: bool,
}

impl FramePoll<'_> {
    fn active(&self) -> bool {
        self.foreground.load(Ordering::Acquire) == self.pid
    }

    pub fn publish<T>(
        self,
        state: &mut KernelState,
        target: Target<'_>,
        snapshot: impl FnOnce(Source<'_>) -> Result<T, String>,
        deliver: impl FnOnce(T, &KernelState),
    ) -> FrameAction {
        // Desktop only polls the compositor for an active receiver. Android
        // samples the overlay even in the background to keep its stamp current.
        if matches!(target, Target::Desktop { .. }) && !self.active() {
            return next_action(state, self.stop_requested, self.active());
        }
        let overlay = match state.presentation_overlay_stamp() {
            Ok(value) => value,
            Err(error) => return fail(state, self.runtime_error, error),
        };
        let (completed, refresh) = match &target {
            Target::Desktop { .. } => (state.framebuffer.presentation_stats.completed(), false),
            Target::Android { refresh, .. } => {
                let pending = refresh.is_some_and(|flag| flag.load(Ordering::Acquire));
                if !self.active() {
                    return next_action(state, self.stop_requested, self.active());
                }
                (0, pending)
            }
        };
        if let Some(due) = self.history.due(
            state.framebuffer.frame_counter,
            overlay,
            completed,
            refresh,
            |last, explicit| presentation_phase(last, Instant::now(), target.interval(explicit)),
        ) {
            let (display, shared) = target.acquire(state);
            match due.capture(state, display, shared, snapshot) {
                Ok(Some(frame)) => deliver(frame, state),
                Ok(None) => return next_action(state, self.stop_requested, true),
                Err(error) => {
                    log::error!("{error}");
                    return fail(state, self.runtime_error, error);
                }
            }
        }
        next_action(state, self.stop_requested, self.active())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pocket_core::kernel::test_support::fresh_kernel;

    #[test]
    fn unlimited_desktop_still_paces_intermediate_draws() {
        let target = Target::Desktop { interval: None };
        assert_eq!(target.interval(true), None);
        assert_eq!(
            target.interval(false),
            Some(Duration::from_nanos(16_666_666))
        );
        let capped = Target::Desktop {
            interval: Some(Duration::from_millis(25)),
        };
        for explicit in [false, true] {
            assert_eq!(capped.interval(explicit), Some(Duration::from_millis(25)));
        }
    }

    #[test]
    fn android_refresh_survives_background_and_throttled_polls() {
        let mut state = fresh_kernel();
        state.framebuffer.resize(3, 2);
        let mut history = FrameHistory::default();
        let refresh = AtomicBool::new(true);
        let foreground = AtomicU32::new(2);
        let mut error = None;
        let mut last_shared = None;
        let mut delivered = 0;
        for step in 0..3 {
            history.last_emit_at = (step == 1).then(|| Instant::now() + Duration::from_secs(60));
            let action = FramePoll {
                history: &mut history,
                runtime_error: &mut error,
                foreground: &foreground,
                pid: 1,
                stop_requested: false,
            }
            .publish(
                &mut state,
                Target::Android {
                    refresh: Some(&refresh),
                    export: None,
                    last_shared: &mut last_shared,
                },
                |source| {
                    assert!(matches!(source, Source::Cpu(_)));
                    Ok(())
                },
                |(), _| delivered += 1,
            );
            assert_eq!(
                action,
                if step == 0 {
                    FrameAction::ContinueInBackground
                } else {
                    FrameAction::Continue
                }
            );
            assert_eq!(refresh.load(Ordering::Acquire), step < 2);
            assert_eq!(last_shared, (step == 2).then_some(false));
            assert_eq!(delivered, usize::from(step == 2));
            foreground.store(1, Ordering::Release);
        }
        assert!(error.is_none());
    }

    #[test]
    fn delivery_rechecks_foreground_after_handoff() {
        let mut state = fresh_kernel();
        state.framebuffer.resize(3, 2);
        let mut history = FrameHistory::default();
        history.last_frame = state.framebuffer.frame_counter.wrapping_add(1);
        let foreground = AtomicU32::new(1);
        let mut error = None;
        let action = FramePoll {
            history: &mut history,
            runtime_error: &mut error,
            foreground: &foreground,
            pid: 1,
            stop_requested: false,
        }
        .publish(
            &mut state,
            Target::Android {
                refresh: None,
                export: None,
                last_shared: &mut None,
            },
            |_| Ok(()),
            |(), _| foreground.store(2, Ordering::Release),
        );
        assert_eq!(action, FrameAction::ContinueInBackground);
        assert!(error.is_none());
    }
}
