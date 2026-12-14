use std::cell::RefCell;
use std::collections::VecDeque;

use serde::Serialize;

thread_local! {
    static SESSION_LOG: RefCell<Option<VecDeque<String>>> = const { RefCell::new(None) };
}

pub fn capture<T>(run: impl FnOnce() -> T) -> (T, Vec<String>) {
    SESSION_LOG.with(|slot| *slot.borrow_mut() = Some(VecDeque::new()));
    let result = run();
    let log = SESSION_LOG.with(|slot| slot.borrow_mut().take().unwrap_or_default());
    (result, log.into())
}

pub fn record(record: &log::Record<'_>) {
    if record.level() > log::Level::Info {
        return;
    }
    SESSION_LOG.with(|slot| {
        if let Some(lines) = slot.borrow_mut().as_mut() {
            if lines.len() == 64 {
                lines.pop_front();
            }
            let line = format!("[{} {}] {}", record.level(), record.target(), record.args());
            lines.push_back(line.chars().take(2048).collect());
        }
    });
}

#[derive(Debug, Serialize)]
pub struct Diagnostic {
    pub title: &'static str,
    pub reason: String,
    pub details: String,
}

pub fn startup_failure(reason: String, log: Vec<String>) -> Diagnostic {
    Diagnostic {
        title: "Could not start the application",
        details: [reason.as_str(), &log.join("\n")].join("\n\n"),
        reason,
    }
}

/// Nonfatal checkpoint operations use the same diagnostic view as session errors.
pub fn snapshot_failure(restore: bool, reason: String, details: String) -> Diagnostic {
    Diagnostic {
        title: if restore {
            "Could not restore snapshot"
        } else {
            "Could not save snapshot"
        },
        details: if details.is_empty() {
            reason.clone()
        } else {
            format!("{reason}\n\n{details}")
        },
        reason,
    }
}

/// Limit exit-code and stderr heuristics to startup, excluding frontend teardown.
pub const STARTUP_DIAGNOSTIC_WINDOW: std::time::Duration = std::time::Duration::from_secs(2);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ExitPhase {
    Normal,
    Startup,
    BeforeDisplay,
    BriefDisplay,
}

impl ExitPhase {
    /// Only opted-in CAB sessions report a clean exit after a brief splash.
    pub fn for_session(elapsed: std::time::Duration, watch: bool, no_display: bool) -> Self {
        if watch && !no_display && elapsed < std::time::Duration::from_secs(1) {
            return Self::BriefDisplay;
        }
        Self::from_run(elapsed < STARTUP_DIAGNOSTIC_WINDOW, watch && no_display)
    }
    fn from_run(early: bool, no_display: bool) -> Self {
        if !early {
            Self::Normal
        } else if no_display {
            Self::BeforeDisplay
        } else {
            Self::Startup
        }
    }
}

pub fn classify(
    stopped: bool,
    started: bool,
    exit_code: u32,
    phase: ExitPhase,
    runtime_error: Option<&str>,
    summary: &str,
    log: Vec<String>,
) -> Option<Diagnostic> {
    if stopped {
        return None;
    }
    let startup_exit = phase != ExitPhase::Normal;
    let code = format!("Exit code 0x{exit_code:08X}.");
    let (title, reason) = if !started {
        (
            "Could not start the application",
            summary.lines().last().unwrap_or(&code).to_owned(),
        )
    } else if let Some(error) = runtime_error {
        ("Emulation stopped", error.to_owned())
    } else if startup_exit && exit_code != 0 {
        ("The application exited during startup", code.clone())
    } else {
        if !startup_exit {
            return None;
        }
        let fallback = match phase {
            ExitPhase::BeforeDisplay => Some("The application closed before displaying an image."),
            ExitPhase::BriefDisplay => {
                Some("The application closed less than a second after launch.")
            }
            _ => None,
        };
        let reason = log
            .iter()
            .rev()
            .find_map(|line| line.strip_prefix("[INFO pockethle_guest_stderr] "))
            .or(fallback)?;
        ("The application exited during startup", reason.to_owned())
    };
    Some(Diagnostic {
        title,
        reason,
        details: [code.as_str(), summary, &log.join("\n")].join("\n\n"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_stderr_explains_a_clean_exit_without_reporting_normal_quits() {
        let stderr = || vec!["[INFO pockethle_guest_stderr] Initialization failed".into()];
        let diagnostic = classify(false, true, 0, ExitPhase::Startup, None, "", stderr()).unwrap();
        assert_eq!(diagnostic.reason, "Initialization failed");
        assert!(diagnostic.details.contains("Exit code 0x00000000."));
        assert!(classify(false, true, 0, ExitPhase::Normal, None, "", stderr()).is_none());
        assert!(classify(false, true, 0, ExitPhase::Startup, None, "", vec![]).is_none());
        assert!(classify(true, true, 0, ExitPhase::Startup, None, "", stderr()).is_none());
    }

    #[test]
    fn silent_initial_exit_has_details_without_reporting_user_stops() {
        let phase = ExitPhase::from_run(true, true);
        let d = classify(false, true, 0, phase, None, "file probe", vec![]).unwrap();
        assert!(d.details.contains("file probe"));
        assert!(classify(true, true, 0, phase, None, "", vec![]).is_none());
        for phase in [
            ExitPhase::from_run(false, true),
            ExitPhase::from_run(true, false),
        ] {
            assert!(classify(false, true, 0, phase, None, "", vec![]).is_none());
        }
    }
    #[test]
    fn transient_splash_does_not_hide_immediate_exit() {
        let short = std::time::Duration::from_millis(100);
        for (elapsed, watch, expected) in [
            (short, true, true),
            (short, false, false),
            (STARTUP_DIAGNOSTIC_WINDOW, true, false),
        ] {
            let phase = ExitPhase::for_session(elapsed, watch, false);
            assert_eq!(
                classify(false, true, 0, phase, None, "", vec![]).is_some(),
                expected
            );
        }
    }

    #[test]
    fn guest_exit_codes_trigger_diagnostics_during_startup_only() {
        assert!(classify(false, true, 13, ExitPhase::Normal, None, "", vec![]).is_none());

        let startup = classify(false, true, 13, ExitPhase::Startup, None, "", vec![]).unwrap();
        assert_eq!(startup.reason, "Exit code 0x0000000D.");

        let crash = classify(
            false,
            true,
            13,
            ExitPhase::Normal,
            Some("CPU exception"),
            "",
            vec![],
        )
        .unwrap();
        assert_eq!(crash.reason, "CPU exception");
    }
}
