//! Synchronous cross-thread window sends. Register continuations belong to the
//! scheduler's existing NotifyMessageFrame; deadlines use its guest clock.
use serde::{Deserialize, Serialize};
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Operation {
    Message,
    DestroyWindow,
    EnableWindow,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Pending {
    pub id: u64,
    pub sender: usize,
    pub thunk: u32,
    pub sp: u32,
    pub output: u32,
    pub recipient: usize,
    pub args: [u32; 4],
    pub operation: Operation,
    pub result: Option<Result<u32, u32>>,
    pub delivered: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Callback {
    pub thread: usize,
    pub thunk: u32,
    pub sp: u32,
    pub pending: Option<u64>,
    pub output: u32,
    pub builtin: bool,
    pub operation: Operation,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct State {
    pub next_id: u64,
    pub pending: Vec<Pending>,
    pub callbacks: Vec<Callback>,
    pub masks: std::collections::BTreeMap<(usize, u32, u32), u32>,
}
impl State {
    pub fn validate(&self, schedule: &crate::ScheduleSnapshot) -> Result<(), String> {
        let mut ids = std::collections::HashSet::new();
        let mut keys = std::collections::HashSet::new();
        if self.pending.len() > 256
            || self.callbacks.len() > 128
            || self.masks.len() > 4096
            || self.masks.keys().any(|k| !schedule.contains_thread(k.0))
        {
            return Err("checkpoint send quota".into());
        }
        for p in &self.pending {
            if p.id == 0
                || p.id > self.next_id
                || !ids.insert(p.id)
                || !keys.insert((p.sender, p.thunk, p.sp))
                || p.sender == p.recipient
                || p.thunk == 0
                || p.sp == 0
                || p.args[0] == 0
                || !schedule.contains_thread(p.sender)
                || !schedule.contains_thread(p.recipient)
                || !schedule.has_wait(p.sender, p.thunk, p.sp)
            {
                return Err("invalid checkpoint pending send".into());
            }
        }
        keys.clear();
        let mut callback_ids = std::collections::HashSet::new();
        for c in &self.callbacks {
            if !keys.insert((c.thread, c.thunk, c.sp))
                || !schedule.contains_thread(c.thread)
                || !schedule.has_window_notify(c.thread, c.thunk, c.sp)
                || c.pending.is_some_and(|id| {
                    id == 0
                        || id > self.next_id
                        || !callback_ids.insert(id)
                        || self
                            .pending
                            .iter()
                            .any(|p| p.id == id && (!p.delivered || p.recipient != c.thread))
                })
            {
                return Err("invalid checkpoint send callback".into());
            }
        }
        Ok(())
    }
}

impl State {
    /// Cancel abandoned calls without touching another thread's guest stack.
    /// Returned keys wake senders whose receiver has gone away.
    pub fn retire(
        &mut self,
        abandoned: impl Fn(usize, u32) -> bool,
        dead: impl Fn(usize) -> bool,
    ) -> Vec<(usize, u32, u32)> {
        let receivers: std::collections::HashSet<_> = self
            .callbacks
            .iter()
            .filter(|c| abandoned(c.thread, c.sp))
            .filter_map(|c| c.pending)
            .collect();
        self.callbacks.retain(|c| !abandoned(c.thread, c.sp));
        self.masks.retain(|k, _| !abandoned(k.0, k.2));
        self.pending.retain(|p| !abandoned(p.sender, p.sp));
        let mut wake = Vec::new();
        for p in &mut self.pending {
            if p.result.is_none() && (dead(p.recipient) || receivers.contains(&p.id)) {
                p.result = Some(Err(995));
                wake.push((p.sender, p.thunk, p.sp));
            }
        }
        wake
    }
}
