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
        self.claim(pid, None)
    }

    /// A fresh install is exclusive, even for the current PID. Only the
    /// already bound view may renew its own slot without dropping queued keys.
    fn claim(&self, pid: u32, previous: Option<&(u32, Self)>) -> bool {
        let renew =
            previous.is_some_and(|(old_pid, old)| *old_pid == pid && Arc::ptr_eq(&old.0, &self.0));
        if let Some((old_pid, old)) = previous.filter(|_| !renew) {
            // Release before locking the destination. Never hold two desktop locks.
            old.remove(*old_pid);
        }
        let mut queue = self.0.lock().unwrap_or_else(|e| e.into_inner());
        match queue.owner {
            Some(owner) => renew && owner == pid,
            None => {
                queue.owner = Some(pid);
                true
            }
        }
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

/// The registration and the shared desktop slot have a single lifetime.
/// An in-flight callback can finish after the hook has been removed.
impl crate::window_aux::WindowAux {
    pub fn bind_keyboard(&mut self, pid: u32, desktop: DesktopInput) {
        if self.keyboard_hook.is_some() && !desktop.claim(pid, self.desktop_input.as_ref()) {
            self.keyboard_hook = None;
        }
        self.desktop_input = Some((pid, desktop));
    }

    pub fn install_keyboard_hook(&mut self, hook: Registration) -> bool {
        let Some((pid, desktop)) = &self.desktop_input else {
            return false;
        };
        if self.keyboard_hook.is_some() || !desktop.register(*pid) {
            return false;
        }
        self.keyboard_hook = Some(hook);
        true
    }

    pub fn remove_keyboard_hook(&mut self) -> bool {
        if self.keyboard_hook.take().is_none() {
            return false;
        }
        if let Some((pid, desktop)) = &self.desktop_input {
            desktop.remove(*pid);
        }
        true
    }

    pub fn desktop_keyboard(&self) -> Option<&DesktopInput> {
        self.desktop_input.as_ref().map(|(_, keyboard)| keyboard)
    }

    pub fn keyboard_callback_active(&self) -> bool {
        self.keyboard_callback.is_some()
    }

    pub fn take_keyboard_request(&self, thread: usize) -> Option<(u32, Request)> {
        let hook = self.keyboard_hook.filter(|hook| hook.thread == thread)?;
        let (pid, desktop) = self.desktop_input.as_ref()?;
        if self.keyboard_callback_active() {
            return None;
        }
        Some((hook.callback, desktop.take(*pid)?))
    }

    pub fn begin_keyboard_callback(&mut self, callback: Callback) {
        debug_assert!(!self.keyboard_callback_active());
        self.keyboard_callback = Some(callback);
    }

    pub fn take_keyboard_return(
        &mut self,
        thread: usize,
        thunk: u32,
        stack: u32,
    ) -> Option<Callback> {
        self.keyboard_callback
            .take_if(|f| f.thread == thread && f.thunk == thunk && f.frame.sp == stack)
    }
}

#[test]
fn desktop_hook_ownership_survives_competing_threads_and_releases_the_slot() {
    let desktop = DesktopInput::default();
    let mut a = crate::window_aux::WindowAux::default();
    let mut b = crate::window_aux::WindowAux::default();
    let hook = Registration {
        thread: 3,
        callback: 0x1000,
    };
    assert!(!a.install_keyboard_hook(hook));
    a.bind_keyboard(10, desktop.clone());
    b.bind_keyboard(11, desktop.clone());
    assert!(a.install_keyboard_hook(hook));
    assert!(!b.install_keyboard_hook(hook));
    assert!(!b.remove_keyboard_hook());
    let _reply = desktop
        .request(65, true, Instant::now() + Duration::from_secs(10))
        .unwrap();
    assert!(a.take_keyboard_request(2).is_none());
    let (address, request) = a.take_keyboard_request(3).unwrap();
    assert_eq!(address, hook.callback);
    a.begin_keyboard_callback(Callback {
        request,
        frame: GuestCallFrame {
            args: [0; 4],
            sp: 123,
            lr: 0,
        },
        thunk: 77,
        thread: 3,
        parameter: 1,
    });
    assert!(a.remove_keyboard_hook());
    assert!(b.install_keyboard_hook(hook));
    for (thread, thunk, sp) in [(2, 77, 123), (3, 78, 123), (3, 77, 122)] {
        assert!(a.take_keyboard_return(thread, thunk, sp).is_none());
    }
    assert!(a.take_keyboard_return(3, 77, 123).is_some());
    assert!(!a.keyboard_callback_active());
}

#[cfg(test)]
mod binding_tests {
    use super::*;
    use crate::window_aux::WindowAux;

    const HOOK: Registration = Registration {
        thread: 3,
        callback: 0x1000,
    };

    fn installed(pid: u32, desktop: &DesktopInput) -> WindowAux {
        let mut view = WindowAux::default();
        view.bind_keyboard(pid, desktop.clone());
        assert!(view.install_keyboard_hook(HOOK));
        view
    }

    #[test]
    fn rebinding_preserves_the_pending_key_and_exclusive_registration() {
        let desktop = DesktopInput::default();
        let mut view = installed(1, &desktop);
        let reply = desktop
            .request(65, true, Instant::now() + Duration::from_secs(10))
            .unwrap();
        view.bind_keyboard(1, desktop.clone());
        assert!(!view.install_keyboard_hook(HOOK));
        assert!(!desktop.register(1));
        assert!(!desktop.register(2));
        let (address, key) = view.take_keyboard_request(HOOK.thread).unwrap();
        assert_eq!((address, key.vk), (HOOK.callback, 65));
        key.result.send(true).unwrap();
        assert_eq!(reply.try_recv(), Ok(true));
        assert!(view.remove_keyboard_hook());
        assert!(desktop.register(2));
    }

    #[test]
    fn reacquires_a_released_lease_without_stealing_another_process_slot() {
        let desktop = DesktopInput::default();
        let mut view = installed(1, &desktop);
        desktop.remove(1);
        view.bind_keyboard(1, desktop.clone());
        assert!(!desktop.register(2));
        desktop.remove(1);
        assert!(desktop.register(2));
        view.bind_keyboard(1, desktop.clone());
        assert!(!view.remove_keyboard_hook());
        assert!(!desktop.register(1));
    }

    #[test]
    fn changing_pid_or_desktop_releases_the_old_slot() {
        let old = DesktopInput::default();
        let new = DesktopInput::default();
        let mut view = installed(1, &old);
        view.bind_keyboard(2, old.clone());
        let _reply = old.request(42, false, Instant::now()).unwrap();
        assert!(old.take(1).is_none());
        assert_eq!(view.take_keyboard_request(HOOK.thread).unwrap().1.vk, 42);
        view.bind_keyboard(2, new.clone());
        assert!(old.register(3));
        assert!(!new.register(3));
        assert!(view.remove_keyboard_hook());
        assert!(new.register(3));
    }

    #[test]
    fn occupied_destination_never_adopts_an_unrelated_hook_with_the_same_pid() {
        let old = DesktopInput::default();
        let busy = DesktopInput::default();
        let mut view = installed(1, &old);
        assert!(busy.register(1));
        view.bind_keyboard(1, busy.clone());
        assert!(!view.remove_keyboard_hook());
        assert!(old.register(2));
        assert!(!busy.register(2));
    }
}
