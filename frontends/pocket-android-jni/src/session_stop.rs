//! Serialize terminal user stops with the one transition that can clear a stop.
//! Emulation threads still poll the atomic flag without taking a lock.
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex, MutexGuard,
};

#[derive(Default)]
pub(super) struct SessionStop {
    user: Mutex<bool>,
    flag: Arc<AtomicBool>,
}

impl SessionStop {
    fn user(&self) -> MutexGuard<'_, bool> {
        self.user
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    pub(super) fn flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.flag)
    }

    pub(super) fn user_requested(&self) -> bool {
        *self.user()
    }

    pub(super) fn request_user_stop(&self) {
        let mut user = self.user();
        *user = true;
        self.flag.store(true, Ordering::Release);
    }

    #[cfg(feature = "unicorn")]
    pub(super) fn pause_for_restore(&self) {
        self.flag.store(true, Ordering::Release);
    }

    /// Called only after joining the previous workers. None means cancellation.
    /// Keep the guard through reset so a later user stop can never be erased.
    #[cfg(feature = "unicorn")]
    pub(super) fn resume_after_join<T>(
        &self,
        prepared: Option<T>,
        failure: &pocket_session::SessionFailure,
    ) -> Result<Option<T>, String> {
        let user = self.user();
        if *user {
            return Ok(None);
        }
        let snapshot = prepared.ok_or_else(|| "Missing validated snapshot".to_owned())?;
        failure.reset_after_join(&self.flag);
        Ok(Some(snapshot))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_user_stops_reach_existing_and_future_workers() {
        let stop = SessionStop::default();
        let worker = stop.flag();
        assert!(!stop.user_requested());
        assert!(!worker.load(Ordering::Acquire));
        stop.request_user_stop();
        stop.request_user_stop();
        assert!(stop.user_requested());
        assert!(worker.load(Ordering::Acquire));
        assert!(stop.flag().load(Ordering::Acquire));
    }

    #[cfg(feature = "unicorn")]
    mod restore {
        use super::*;
        use pocket_session::SessionFailure;
        use std::{sync::Barrier, thread};

        #[test]
        fn stop_between_preparation_and_restart_cancels_the_restore() {
            let stop = SessionStop::default();
            let failure = SessionFailure::default();
            stop.pause_for_restore();
            assert!(!stop.user_requested());
            failure.signal(&stop.flag(), "previous".into());
            stop.request_user_stop();
            assert_eq!(stop.resume_after_join(Some(42), &failure), Ok(None));
            assert!(stop.flag().load(Ordering::Acquire));
            assert_eq!(failure.first().as_deref(), Some("previous"));
        }

        #[test]
        fn stop_after_restart_remains_visible_to_the_new_worker() {
            let stop = SessionStop::default();
            let failure = SessionFailure::default();
            stop.pause_for_restore();
            failure.signal(&stop.flag(), "previous".into());
            assert_eq!(stop.resume_after_join(Some(42), &failure), Ok(Some(42)));
            assert!(!stop.flag().load(Ordering::Acquire));
            assert!(failure.first().is_none());
            let worker = stop.flag();
            stop.request_user_stop();
            assert!(worker.load(Ordering::Acquire));
        }

        #[test]
        fn missing_snapshot_cannot_clear_a_stop_or_mask_cancellation() {
            let stop = SessionStop::default();
            let failure = SessionFailure::default();
            stop.pause_for_restore();
            assert_eq!(
                stop.resume_after_join::<()>(None, &failure),
                Err("Missing validated snapshot".into())
            );
            assert!(stop.flag().load(Ordering::Acquire));
            stop.request_user_stop();
            assert_eq!(stop.resume_after_join::<()>(None, &failure), Ok(None));
        }

        #[test]
        fn racing_stop_and_restart_always_end_stopped() {
            let stop = SessionStop::default();
            let failure = SessionFailure::default();
            stop.pause_for_restore();
            let start = Barrier::new(2);
            thread::scope(|scope| {
                scope.spawn(|| {
                    start.wait();
                    stop.request_user_stop();
                });
                start.wait();
                let _decision = stop.resume_after_join(Some(42), &failure).unwrap();
            });
            assert!(stop.user_requested());
            assert!(stop.flag().load(Ordering::Acquire));
        }
    }
}
