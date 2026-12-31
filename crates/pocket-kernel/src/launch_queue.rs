//! Foreground process handoff. A restored child retains priority over new
//! requests. Timer notifications use deadline order and a stable key tie-break.
use super::ProcessLaunch;
use std::{collections::HashMap, time::SystemTime};
type CallKey = (usize, u32, u32);
#[derive(Default)]
pub struct LaunchQueue {
    /// Only frontends with foreground handoff support may expose SD launch.
    pub(super) enabled: bool,
    // Host capability, never part of a guest checkpoint.
    concurrent_only: bool,
    pub(super) pending: Option<ProcessLaunch>,
    /// Synchronous foreground child already launched; the caller's CPU stays
    /// at its checkpoint continuation until that process has torn down.
    pub(super) suspended: Option<ProcessLaunch>,
    pub(super) scheduled: HashMap<String, (std::time::SystemTime, String)>,
    pub(super) replies: HashMap<CallKey, Result<u32, u32>>,
}

impl LaunchQueue {
    pub fn enable(&mut self) {
        self.enabled = true;
        self.concurrent_only = false;
    }
    /// Native CLI workers cannot suspend a preserved parent for SDCreateProcess.
    pub fn enable_concurrent_only(&mut self) {
        self.enabled = true;
        self.concurrent_only = true;
    }
    pub fn supports_handoff(&self) -> bool {
        self.enabled && !self.concurrent_only
    }
    pub fn enabled(&self) -> bool {
        self.enabled
    }
    /// Only one child can await dispatch. A suspended parent owns a
    /// separate slot and must not prevent a new pending request.
    pub fn enqueue(&mut self, request: ProcessLaunch) -> Result<(), ProcessLaunch> {
        if self.pending.is_some() {
            return Err(request);
        }
        self.pending = Some(request);
        Ok(())
    }
    pub fn pending(&self) -> Option<&ProcessLaunch> {
        self.pending.as_ref()
    }
    pub fn take_pending(&mut self) -> Option<ProcessLaunch> {
        self.pending.take()
    }
    pub fn restore_foreground(&mut self, request: ProcessLaunch) {
        self.suspended = Some(request);
    }
    pub fn foreground_active(&self) -> bool {
        self.suspended.is_some()
    }
    pub fn foreground_idle(&self) -> bool {
        self.suspended.is_none()
    }
    /// The boolean distinguishes resuming a serialized child from its first run.
    pub fn claim_foreground(&mut self) -> Option<(ProcessLaunch, bool)> {
        let restoring = self.foreground_active();
        if !restoring {
            self.suspended = self.take_pending();
        }
        self.suspended.clone().map(|request| (request, restoring))
    }
    pub fn finish_foreground(&mut self) {
        self.suspended = None;
    }
    pub fn reply(&mut self, key: CallKey, result: Result<u32, u32>) {
        self.replies.insert(key, result);
    }
    pub fn take_reply(&mut self, key: &CallKey) -> Option<Result<u32, u32>> {
        self.replies.remove(key)
    }
    pub fn replies(&self) -> &HashMap<CallKey, Result<u32, u32>> {
        &self.replies
    }
    pub fn scheduled(&self) -> &HashMap<String, (SystemTime, String)> {
        &self.scheduled
    }
    pub fn schedule(&mut self, key: String, deadline: SystemTime, target: String) {
        self.scheduled.insert(key, (deadline, target));
    }
    pub fn cancel(&mut self, key: &str) {
        self.scheduled.remove(key);
    }
    pub(super) fn take_due(&mut self, now: SystemTime) -> Option<String> {
        let (key, _) = self
            .scheduled
            .iter()
            .filter(|(_, (deadline, _))| *deadline <= now)
            .min_by_key(|(key, (deadline, _))| (*deadline, *key))?;
        let key = key.clone();
        let (_, guest_path) = self.scheduled.remove(&key)?;
        Some(guest_path)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn concurrent_launch_does_not_advertise_sd_handoff() {
        let mut queue = LaunchQueue::default();
        assert!(!queue.supports_handoff());
        queue.enable_concurrent_only();
        assert!(queue.enabled());
        assert!(!queue.supports_handoff());
        queue.enable();
        assert!(queue.supports_handoff());
    }
    #[test]
    fn deadlines_are_stable_across_replacement_and_cancellation() {
        let mut q = LaunchQueue::default();
        let now = SystemTime::UNIX_EPOCH;
        let future = now + std::time::Duration::from_secs(2);
        for k in ["b", "a", "c"] {
            q.schedule(k.into(), now, k.into());
        }
        q.schedule("c".into(), future, "new".into());
        assert_eq!(q.take_due(now).as_deref(), Some("a"));
        q.cancel("b");
        assert!(q.take_due(now).is_none());
        assert_eq!(q.take_due(future).as_deref(), Some("new"));
    }
    #[test]
    fn replies_are_consumed_once_per_call_site() {
        let mut q = LaunchQueue::default();
        q.reply((1, 2, 3), Err(5));
        q.reply((1, 2, 4), Ok(9));
        assert_eq!(q.take_reply(&(1, 2, 3)), Some(Err(5)));
        assert_eq!(q.take_reply(&(1, 2, 3)), None);
        assert_eq!(q.take_reply(&(1, 2, 4)), Some(Ok(9)));
    }
}

#[test]
fn restored_foreground_child_has_priority_over_a_queued_request() {
    let request = |process_handle| ProcessLaunch {
        concurrent: false,
        command_line: String::new(),
        creation_flags: 0,
        call_key: None,
        executable: Default::default(),
        guest_path: String::new(),
        process_handle,
        thread_handle: 0,
    };
    let mut q = LaunchQueue::default();
    assert!(q.claim_foreground().is_none());
    q.enqueue(request(1)).unwrap();
    assert_eq!(q.enqueue(request(3)).unwrap_err().process_handle, 3);
    assert_eq!(q.pending().unwrap().process_handle, 1);
    let (first, resumed) = q.claim_foreground().unwrap();
    assert!(!resumed);
    assert_eq!(first.process_handle, 1);
    q.enqueue(request(2)).unwrap();
    let (again, resumed) = q.claim_foreground().unwrap();
    assert!(resumed);
    assert_eq!(again.process_handle, 1);
    q.finish_foreground();
    let (second, resumed) = q.claim_foreground().unwrap();
    assert!(!resumed);
    assert_eq!(second.process_handle, 2);
}
