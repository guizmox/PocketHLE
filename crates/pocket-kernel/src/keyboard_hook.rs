//! Low-level keyboard hooks operate on guest input within one emulated desktop.
use crate::{GuestCallFrame, InputEvent};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

pub const TIMEOUT: Duration = Duration::from_millis(500);
pub const HANDLE: u32 = 0xdead4b00;
const MAX_PENDING_KEYS: usize = 256;

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Registration {
    pub thread: usize,
    pub callback: u32,
}

#[derive(Clone, Debug)]
pub struct Request {
    pub vk: u16,
    pub down: bool,
    pub result: mpsc::Sender<bool>,
    pub deadline: Instant,
}

#[derive(Clone, Debug)]
pub struct Callback {
    pub request: Request,
    pub frame: GuestCallFrame,
    pub thunk: u32,
    pub thread: usize,
    pub parameter: u32,
}

#[derive(Debug, Default)]
struct Queue {
    active: bool,
    owner: Option<u32>,
    requests: VecDeque<Request>,
    injected: VecDeque<InputEvent>,
}

#[derive(Clone, Debug, Default)]
pub struct DesktopInput(Arc<Mutex<Queue>>);

impl DesktopInput {
    pub fn set_active(&self, active: bool) {
        let mut queue = self.0.lock().unwrap_or_else(|e| e.into_inner());
        queue.active = active;
        if !active {
            queue.requests.clear();
            queue.injected.clear();
        }
    }

    pub fn is_active(&self) -> bool {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).active
    }

    pub fn register(&self, pid: u32) -> bool {
        let mut queue = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if queue.owner.is_some() {
            return false;
        }
        queue.owner = Some(pid);
        true
    }

    pub fn remove(&self, pid: u32) {
        let mut queue = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if queue.owner == Some(pid) {
            queue.owner = None;
            queue.requests.clear();
        }
    }

    pub fn request(&self, vk: u16, down: bool, deadline: Instant) -> Option<mpsc::Receiver<bool>> {
        let mut queue = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if queue.owner.is_none() || queue.requests.len() >= MAX_PENDING_KEYS {
            return None;
        }
        let (result, response) = mpsc::channel();
        queue.requests.push_back(Request {
            vk,
            down,
            result,
            deadline,
        });
        Some(response)
    }

    pub fn take(&self, pid: u32) -> Option<Request> {
        let mut queue = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if queue.owner != Some(pid) {
            return None;
        }
        let now = Instant::now();
        while let Some(request) = queue.requests.pop_front() {
            // The desktop can forward an expired key, but a hook still needs
            // its release to clear any state that it recorded on key-down.
            if !request.down || now < request.deadline {
                return Some(request);
            }
        }
        None
    }

    pub fn inject(&self, events: &[InputEvent]) -> bool {
        let mut queue = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if queue.injected.len().saturating_add(events.len()) > MAX_PENDING_KEYS {
            return false;
        }
        queue.injected.extend(events.iter().copied());
        true
    }

    pub fn take_injected(&self) -> VecDeque<InputEvent> {
        let mut queue = self.0.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut queue.injected)
    }
}
