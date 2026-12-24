//! Every accepted request gets a terminal result, even if its owner unwinds.
use super::Reply;

pub(super) struct Replies(Vec<Reply>);

impl Replies {
    pub(super) fn take(pending: &mut Vec<Reply>) -> Self {
        Self(std::mem::take(pending))
    }

    pub(super) fn finish(mut self, result: Result<u64, String>) {
        for reply in self.0.drain(..) {
            let _ = reply.send(result.clone());
        }
    }

    pub(super) fn write(self, save: impl FnOnce() -> Result<u64, String> + Send + 'static) {
        // The worker owns the only live guard once spawn succeeds. Keep plain
        // senders for the synchronous error path until the thread starts.
        let mut fallback = self;
        let senders = fallback.0.clone();
        let worker = std::thread::Builder::new()
            .name("pockethle-snapshot".into())
            .spawn(move || {
                let replies = Replies(senders);
                let result = save();
                replies.finish(result);
            });
        match worker {
            Ok(_) => fallback.0.clear(),
            Err(error) => fallback.finish(Err(format!("Cannot start snapshot writer: {error}"))),
        }
    }
}

impl Drop for Replies {
    fn drop(&mut self) {
        for reply in self.0.drain(..) {
            let _ = reply.send(Err("Snapshot capture was interrupted".into()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        sync::mpsc::{channel, Receiver, TryRecvError},
        time::Duration,
    };

    fn assert_single(rx: Receiver<Result<u64, String>>, expected: Result<u64, String>) {
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)), Ok(expected));
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
        );
    }

    #[test]
    fn completion_does_not_consume_requests_from_the_next_batch() {
        let (first, a) = channel();
        let (second, b) = channel();
        let (later, c) = channel();
        let mut pending = vec![first, second];
        let replies = Replies::take(&mut pending);
        pending.push(later);
        replies.finish(Ok(42));
        assert_single(a, Ok(42));
        assert_single(b, Ok(42));
        assert_eq!(c.try_recv(), Err(TryRecvError::Empty));
        Replies::take(&mut pending).finish(Ok(43));
        assert_single(c, Ok(43));
    }

    #[test]
    fn dropped_capture_reports_interruption() {
        let (tx, rx) = channel();
        drop(Replies(vec![tx]));
        assert_single(rx, Err("Snapshot capture was interrupted".into()));
    }

    #[test]
    fn disconnected_observer_does_not_hide_writer_failure() {
        let (closed, other) = channel();
        drop(other);
        let (tx, rx) = channel();
        Replies(vec![closed, tx]).write(|| Err("slot unavailable".into()));
        assert_single(rx, Err("slot unavailable".into()));
    }

    #[test]
    fn writer_acknowledges_only_after_persistence() {
        let (tx, rx) = channel();
        let (release, wait) = channel();
        Replies(vec![tx]).write(move || {
            wait.recv_timeout(Duration::from_secs(2)).unwrap();
            Ok(99)
        });
        assert_eq!(rx.try_recv(), Err(TryRecvError::Empty));
        release.send(()).unwrap();
        assert_single(rx, Ok(99));
    }
}
