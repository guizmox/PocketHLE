//! A single asynchronous result paired with the game that requested it.
use std::sync::mpsc::{Receiver, TryRecvError};

pub(super) struct PendingReply<K, T> {
    owner: K,
    receiver: Receiver<Result<T, String>>,
}

impl<K, T> PendingReply<K, T> {
    #[cfg(any(feature = "unicorn", test))]
    pub(super) fn new(owner: K, receiver: Receiver<Result<T, String>>) -> Self {
        Self { owner, receiver }
    }

    /// Keep a live request on an empty channel. Retire a completed or broken
    /// request before the caller can start another operation in the same slot.
    pub(super) fn poll(
        slot: &mut Option<Self>,
        interrupted: &str,
        retry: impl FnOnce(),
    ) -> Option<(K, Result<T, String>)> {
        let result = match slot.as_ref()?.receiver.try_recv() {
            Ok(reply) => reply,
            Err(TryRecvError::Disconnected) => Err(interrupted.to_owned()),
            Err(TryRecvError::Empty) => {
                retry();
                return None;
            }
        };
        Some((slot.take()?.owner, result))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    #[test]
    fn idle_slot_does_not_schedule_a_retry() {
        let mut slot = None::<PendingReply<(), u64>>;
        assert_eq!(PendingReply::poll(&mut slot, "lost", || panic!()), None);
    }

    #[test]
    fn waiting_retains_the_original_owner_until_delivery() {
        let (tx, rx) = channel();
        let mut slot = Some(PendingReply::new("first", rx));
        let mut retries = 0;
        for _ in 0..2 {
            assert_eq!(PendingReply::poll(&mut slot, "lost", || retries += 1), None);
        }
        tx.send(Ok(42)).unwrap();
        drop(tx);
        assert_eq!(
            PendingReply::poll(&mut slot, "lost", || panic!()),
            Some(("first", Ok(42)))
        );
        assert_eq!(retries, 2);
        assert!(slot.is_none());
    }

    #[test]
    fn disconnection_is_reported_once() {
        let (tx, rx) = channel::<Result<u64, String>>();
        let mut slot = Some(PendingReply::new("game", rx));
        drop(tx);
        assert_eq!(
            PendingReply::poll(&mut slot, "lost", || panic!()),
            Some(("game", Err("lost".into())))
        );
        assert_eq!(PendingReply::poll(&mut slot, "lost", || panic!()), None);
    }

    #[test]
    fn worker_error_wins_over_channel_closure() {
        let (tx, rx) = channel::<Result<u64, String>>();
        let mut slot = Some(PendingReply::new(1, rx));
        tx.send(Err("invalid archive".into())).unwrap();
        drop(tx);
        assert_eq!(
            PendingReply::poll(&mut slot, "lost", || panic!()),
            Some((1, Err("invalid archive".into())))
        );
        assert!(slot.is_none());
    }

    #[test]
    fn cancelled_request_cannot_supply_a_replacement_restore() {
        let (old_tx, old_rx) = channel::<Result<Option<String>, String>>();
        let mut slot = Some(PendingReply::new("old", old_rx));
        drop(slot.take());
        let (tx, rx) = channel();
        slot = Some(PendingReply::new("new", rx));
        assert!(old_tx.send(Ok(Some("late".into()))).is_err());
        tx.send(Ok(None)).unwrap();
        assert_eq!(
            PendingReply::poll(&mut slot, "lost", || panic!()),
            Some(("new", Ok(None)))
        );
        assert!(slot.is_none());
    }
}
