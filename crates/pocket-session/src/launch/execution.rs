//! Native execution and exit reporting. Frontends own the final image delivery.
use super::NativeLaunch;
use crate::SessionFailure;
use pocket_core::{kernel::FrameHook, winceapi::startup_trace::Capture, Emulator};
use pocket_library::session_diagnostic::{ExitPhase, STARTUP_DIAGNOSTIC_WINDOW};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

pub enum EntryPoint {
    Fresh,
    #[cfg(feature = "snapshots")]
    Restored(pocket_core::RestoredSession),
}

#[must_use]
pub struct RunReport {
    elapsed: Duration,
    error: Option<String>,
    // Some(empty) still identifies a monitored CAB that emitted no events.
    history: Option<Vec<String>>,
}

impl NativeLaunch<'_> {
    pub fn execute(
        &self,
        emu: &mut Emulator,
        hook: &mut dyn FrameHook,
        entry: EntryPoint,
    ) -> RunReport {
        let watch = matches!(entry, EntryPoint::Fresh)
            && !self.gizmondo
            && !self.game.is_windows_ce()
            && self.is_cab();
        let history = watch.then(|| Capture::start(STARTUP_DIAGNOSTIC_WINDOW));
        let started = Instant::now();
        let profile = super::gpu_timing(self.game, self.config, self.gizmondo);
        let (result, _) =
            pocket_core::winceapi::gles::timing::with_profile(profile, || match entry {
                EntryPoint::Fresh => emu.run_with_hook(hook),
                #[cfg(feature = "snapshots")]
                EntryPoint::Restored(saved) => emu.run_restored(saved, hook),
            });
        RunReport {
            elapsed: started.elapsed(),
            history: history.map(Capture::finish),
            error: result.err().map(|error| format!("{error:#}")),
        }
    }
}

impl RunReport {
    /// Preserve the first failure across siblings before stopping host media.
    pub fn stop(
        &self,
        emu: &mut Emulator,
        runtime_error: &mut Option<String>,
        session_error: &SessionFailure,
        stop: &AtomicBool,
        lines: &mut Vec<String>,
    ) {
        if let Some(error) = &self.error {
            *runtime_error = Some(error.clone());
        }
        if let Some(error) = runtime_error.as_ref() {
            session_error.signal(stop, error.clone());
        }
        lines.push(match &self.error {
            None => "Emulator exited cleanly.".into(),
            Some(error) => format!("Emulator stopped: {error}"),
        });
        emu.stop_audio();
        if let Some(process) = emu.process() {
            if let Err(error) = process.state.registry.flush() {
                lines.push(format!("Cannot save device registry: {error}"));
                log::error!("Cannot save device registry: {error}");
            }
        }
    }

    /// The final framebuffer can be the first visible frame. Classify only
    /// after the frontend has decided whether it was actually presented.
    pub fn finish(
        self,
        emu: &Emulator,
        launched_child: bool,
        blank: bool,
        lines: &mut Vec<String>,
    ) -> (u32, ExitPhase) {
        let code = if self.error.is_some() {
            0xc0000005
        } else {
            emu.process()
                .and_then(|p| p.state.process_exit_code)
                .unwrap_or(0)
        };
        let phase = ExitPhase::for_session(
            self.elapsed,
            self.history.is_some() && !launched_child,
            blank,
        );
        if let Some(events) = self.history {
            if self.elapsed < STARTUP_DIAGNOSTIC_WINDOW || self.error.is_some() {
                lines.push(format!(
                    "Startup: {} ms, no image: {blank}",
                    self.elapsed.as_millis()
                ));
                lines.extend(events);
            }
        }
        (code, phase)
    }
}

/// Refund process RAM and publish completion before joining children. A
/// surviving child can itself be waiting for this process to exit.
pub fn release_process(emu: Emulator, view: Option<crate::ce::ViewLease>, code: u32) {
    let table = emu.process().map(|p| p.state.object_handles.clone());
    drop(emu);
    drop(view);
    pocket_core::winceapi::gles::deferred_frame::release_reader();
    if let Some(table) = table {
        table.complete_process_exit(code);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn final_frame_and_child_launch_change_early_cab_classification() {
        let emu = Emulator::with_stub_cpu();
        for (child, blank, expected) in [
            (false, true, ExitPhase::BeforeDisplay),
            (false, false, ExitPhase::BriefDisplay),
            (true, true, ExitPhase::Startup),
        ] {
            let report = RunReport {
                elapsed: Duration::from_millis(400),
                error: None,
                history: Some(vec![]),
            };
            let (code, phase) = report.finish(&emu, child, blank, &mut Vec::new());
            assert_eq!(code, 0);
            assert!(phase == expected);
        }
    }

    #[test]
    fn only_a_failure_keeps_history_at_the_window_boundary() {
        let emu = Emulator::with_stub_cpu();
        for failed in [false, true] {
            let mut lines = Vec::new();
            let report = RunReport {
                elapsed: STARTUP_DIAGNOSTIC_WINDOW,
                error: failed.then(|| "fault".into()),
                history: Some(vec!["event".into()]),
            };
            let (code, phase) = report.finish(&emu, false, true, &mut lines);
            assert_eq!(code, if failed { 0xc0000005 } else { 0 });
            assert!(phase == ExitPhase::Normal);
            assert_eq!(lines.last().map(String::as_str), failed.then_some("event"));
        }
    }

    #[test]
    fn sibling_failure_stops_run_without_overwriting_first_error() {
        let mut emu = Emulator::with_stub_cpu();
        let report = RunReport {
            elapsed: Duration::ZERO,
            error: Some("second".into()),
            history: None,
        };
        let first = SessionFailure::default();
        first.signal(&AtomicBool::new(false), "first".into());
        let mut local = None;
        let stop = AtomicBool::new(false);
        report.stop(&mut emu, &mut local, &first, &stop, &mut Vec::new());
        assert!(stop.load(std::sync::atomic::Ordering::Acquire));
        assert_eq!(local.as_deref(), Some("second"));
        assert_eq!(first.first().as_deref(), Some("first"));
    }

    #[test]
    fn report_preserves_callback_failure_on_clean_exit() {
        let report = RunReport {
            elapsed: Duration::ZERO,
            error: None,
            history: None,
        };
        let mut local = Some("frame read".to_string());
        let session = crate::Control::default();
        report.stop(
            &mut Emulator::with_stub_cpu(),
            &mut local,
            &session.error,
            &session.stop,
            &mut vec![],
        );
        assert!(session.stop.load(std::sync::atomic::Ordering::Acquire));
        assert_eq!(session.error.first(), local);
    }
    #[test]
    fn clean_report_leaves_siblings_running() {
        let report = RunReport {
            elapsed: Duration::ZERO,
            error: None,
            history: None,
        };
        let session = crate::Control::default();
        report.stop(
            &mut Emulator::with_stub_cpu(),
            &mut None,
            &session.error,
            &session.stop,
            &mut vec![],
        );
        assert!(!session.stop.load(std::sync::atomic::Ordering::Acquire));
        assert!(session.error.first().is_none());
    }
}
