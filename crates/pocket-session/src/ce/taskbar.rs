//! Deliver the registered shell's window notifications through its own
//! guest queue. The desktop exchange stores copies of USER metadata only.
use pocket_core::kernel::{taskbar::ApplicationWindow, KernelState};
use std::{
    collections::HashMap,
    sync::atomic::{AtomicU32, Ordering},
};

#[derive(Default)]
pub(super) struct Taskbar {
    processes: HashMap<u32, (u32, Vec<ApplicationWindow>)>,
    pending: HashMap<u32, (u32, u32)>,
    completed: HashMap<u32, (u32, u32)>,
}

impl Taskbar {
    pub(super) fn remove_process(&mut self, pid: u32) {
        self.processes.remove(&pid);
        self.pending
            .retain(|source, (owner, _)| *source != pid && *owner != pid);
        self.completed.remove(&pid);
    }

    pub(super) fn synchronize(
        &mut self,
        pid: u32,
        state: &mut KernelState,
        foreground: &AtomicU32,
    ) -> Option<u32> {
        use pocket_core::kernel::taskbar::Announcement;
        use std::collections::BTreeMap;

        let mut raised = None;
        let windows = state.taskbar_application_windows();
        self.pending.retain(|&source, &mut (owner, handle)| {
            if owner != pid {
                return true;
            }
            if let Some(window) = windows.iter().find(|window| window.handle == handle) {
                if pocket_core::winceapi::coredll::activate_taskbar_window(state, window.hwnd) {
                    foreground.store(pid, Ordering::Release);
                    raised = Some(window.hwnd);
                }
            }
            self.completed.insert(source, (owner, handle));
            false
        });
        self.processes.insert(pid, (state.active_window(), windows));

        let registration = state.shell_registration.taskbar.map(|(hwnd, _)| hwnd);
        let ce6_or_later = state.is_ce6_or_later_image();
        let announcements = &mut state.shell_registration.taskbar_notifications;
        if announcements.registered != registration {
            announcements.registered = registration;
            announcements.shown.clear();
            announcements.active = None;
            announcements.activation = None;
        }
        let Some(taskbar) = registration else {
            for (_, handle) in std::mem::take(&mut announcements.icon_handles) {
                state.gdi.icons.remove(&handle);
            }
            state.shell_registration.taskbar_windows.foreign.clear();
            state.shell_registration.taskbar_windows.foreground = None;
            return raised;
        };
        if let Some(request) = announcements.activation {
            if self.completed.remove(&pid) == Some(request)
                || !state.object_handles.is_active(request.0)
            {
                announcements.activation = None;
            } else {
                self.pending.insert(pid, request);
            }
        }

        // RegisterTaskBar notifications use WM_USER in both images. GWES
        // changed the window event values in CE6.
        let (created, destroyed, activated, changed) = if ce6_or_later {
            (6, 7, 8, 9)
        } else {
            (1, 2, 4, 6)
        };
        let mut shown = BTreeMap::new();
        let mut foreign = BTreeMap::new();
        let mut active = None;
        let foreground = foreground.load(Ordering::Acquire);
        for (&owner, (focused, windows)) in &self.processes {
            for window in windows {
                let handle = if owner == pid {
                    window.hwnd
                } else {
                    window.handle
                };
                shown.insert(handle, (owner, window.handle, window.title.as_str()));
                if owner == foreground && window.hwnd == *focused {
                    active = Some(handle);
                }
                if owner != pid {
                    foreign.insert(handle, (owner, window.clone()));
                }
            }
        }
        state.shell_registration.taskbar_windows.foreign = foreign;
        state.shell_registration.taskbar_windows.foreground = active;
        let mut queue = |code, hwnd| {
            if state.posted_messages.len() >= 256 {
                return false;
            }
            log::debug!("CE taskbar event {code} for window {hwnd:#010x}");
            state
                .posted_messages
                .push_back((taskbar, 0x400, code, hwnd));
            true
        };
        announcements.shown.retain(|&hwnd, entry| {
            let awaiting_restore = !self.processes.contains_key(&entry.owner)
                && state.object_handles.is_active(entry.owner);
            shown
                .get(&hwnd)
                .is_some_and(|current| current.1 == entry.identity)
                || awaiting_restore
                || !queue(destroyed, hwnd)
        });
        for (hwnd, (owner, identity, title)) in shown {
            let below_limit = announcements.shown.len() < 16384;
            match announcements.shown.get_mut(&hwnd) {
                Some(previous)
                    if previous.identity == identity
                        && previous.title != title
                        && queue(changed, hwnd) =>
                {
                    previous.title = title.to_owned();
                }
                None if below_limit && queue(created, hwnd) => {
                    announcements.shown.insert(
                        hwnd,
                        Announcement {
                            owner,
                            identity,
                            title: title.to_owned(),
                        },
                    );
                }
                _ => {}
            }
        }
        if active != announcements.active
            && active.is_none_or(|hwnd| {
                announcements.shown.contains_key(&hwnd) && queue(activated, hwnd)
            })
        {
            announcements.active = active;
        }
        announcements.icon_handles.retain(|hwnd, handle| {
            if announcements.shown.contains_key(hwnd) {
                true
            } else {
                state.gdi.icons.remove(handle);
                false
            }
        });
        raised
    }
}
