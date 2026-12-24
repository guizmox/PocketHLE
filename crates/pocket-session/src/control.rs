//! Session-wide cancellation and diagnostics, independent of the emulation backend.
use std::sync::{
    atomic::{AtomicBool, AtomicU32, Ordering},
    Arc, Mutex, MutexGuard,
};

/// All workers in one session share the first failure, never a user stop.
#[derive(Clone, Default)]
pub struct SessionFailure(Arc<Mutex<Option<String>>>);

impl SessionFailure {
    fn lock(&self) -> MutexGuard<'_, Option<String>> {
        self.0.lock().unwrap_or_else(|poison| poison.into_inner())
    }

    /// Publish the cause before waking siblings that observe the stop flag.
    pub fn signal(&self, stop: &AtomicBool, error: String) {
        self.lock().get_or_insert(error);
        stop.store(true, Ordering::Release);
    }

    pub fn first(&self) -> Option<String> {
        self.lock().clone()
    }

    /// A process reporting its own failure retains the more specific diagnostic.
    pub fn diagnostic(&self, local: Option<&str>) -> Option<String> {
        local.map(str::to_owned).or_else(|| self.first())
    }

    /// Only the owner may reuse a session after all previous workers have joined.
    pub fn reset_after_join(&self, stop: &AtomicBool) {
        *self.lock() = None;
        stop.store(false, Ordering::Release);
    }
}

#[derive(Clone)]
pub struct Control {
    pub stop: Arc<AtomicBool>,
    pub error: SessionFailure,
    pub foreground: Arc<AtomicU32>,
}

impl Default for Control {
    fn default() -> Self {
        Self {
            stop: Arc::new(AtomicBool::new(false)),
            error: SessionFailure::default(),
            foreground: Arc::new(AtomicU32::new(1)),
        }
    }
}

impl Control {
    pub fn fail(&self, error: String) {
        self.error.signal(&self.stop, error);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::Barrier, thread};

    #[test]
    fn local_diagnostic_does_not_replace_the_shared_cause() {
        let session = Control::default();
        session.fail("first".into());
        session.clone().fail("second".into());
        assert_eq!(
            session.error.diagnostic(Some("local")).as_deref(),
            Some("local")
        );
        assert_eq!(session.error.diagnostic(None).as_deref(), Some("first"));
    }

    #[test]
    fn concurrent_workers_agree_on_one_cause() {
        let session = Control::default();
        let start = Barrier::new(4);
        thread::scope(|scope| {
            let jobs: Vec<_> = (0..4)
                .map(|id| {
                    let worker = session.clone();
                    let start = &start;
                    scope.spawn(move || {
                        start.wait();
                        worker.fail(id.to_string());
                        worker.error.first().unwrap()
                    })
                })
                .collect();
            for job in jobs {
                let cause = job.join().unwrap();
                assert!(session.stop.load(Ordering::Acquire));
                assert_eq!(session.error.first(), Some(cause));
            }
        });
    }

    #[test]
    fn user_stop_and_restart_do_not_inherit_a_failure() {
        let session = Control::default();
        session.stop.store(true, Ordering::Release);
        assert!(session.error.first().is_none());
        session.fail("old".into());
        session.error.reset_after_join(&session.stop);
        assert!(!session.stop.load(Ordering::Acquire));
        assert!(session.error.first().is_none());
        session.fail("new".into());
        assert_eq!(session.error.first().as_deref(), Some("new"));
    }

    #[test]
    fn poisoned_diagnostics_remain_readable_and_resettable() {
        let session = Control::default();
        let worker = session.clone();
        let panic = thread::spawn(move || {
            let mut slot = worker.error.lock();
            *slot = Some("original".into());
            panic!("simulated worker failure");
        });
        assert!(panic.join().is_err());
        session.fail("secondary".into());
        assert_eq!(session.error.first().as_deref(), Some("original"));
        session.error.reset_after_join(&session.stop);
        assert!(session.error.first().is_none());
    }
}
