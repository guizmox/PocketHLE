//! Device-owned delivery state for the classic shell and user notification APIs.
use super::{key, Context};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};

const MAX_FILE_CHANGES: usize = 256;
const MAX_USER_ALERTS: usize = 1024;
const FIRST_ALERT: u32 = 0x4e54_0001;
const LAST_ALERT: u32 = 0x4e54_ffff;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileChange {
    pub event: u32,
    pub path: String,
    pub destination: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Alert {
    app: String,
    deadline: u64,
    handled: bool,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegacyNotifications {
    pub(super) watches: BTreeMap<u32, super::directory::Watch>,
    filesystem: Option<(u32, u32)>,
    file_changes: VecDeque<FileChange>,
    user_alerts: BTreeMap<u32, Alert>,
    last_alert: u32,
}

fn valid_name(name: &str, max: usize) -> bool {
    !name.is_empty() && !name.contains('\0') && name.encode_utf16().count() <= max
}

impl LegacyNotifications {
    pub(super) fn validate(&self) -> Result<(), String> {
        if self
            .filesystem
            .is_some_and(|(owner, entry)| owner == 0 || entry < 0x1000)
            || (self.filesystem.is_none() && !self.file_changes.is_empty())
            || self.file_changes.len() > MAX_FILE_CHANGES
            || self.file_changes.iter().any(|change| {
                !matches!(
                    change.event,
                    1 | 2 | 4 | 8 | 16 | 0x800 | 0x1000 | 0x2000 | 0x20000
                ) || !valid_name(&change.path, 1024)
                    || change
                        .destination
                        .as_ref()
                        .is_some_and(|p| !valid_name(p, 1024))
                    || (matches!(change.event, 1 | 0x20000) != change.destination.is_some())
            })
            || self.watches.len() > 1024
            || self.watches.values().any(|w| !w.valid())
            || self.user_alerts.len() > MAX_USER_ALERTS
            || (self.last_alert != 0 && !(FIRST_ALERT..=LAST_ALERT).contains(&self.last_alert))
            || self.user_alerts.iter().any(|(&id, a)| {
                id < FIRST_ALERT || id > self.last_alert || !valid_name(&a.app, 1024)
            })
        {
            return Err("invalid legacy CE notification checkpoint".into());
        }
        Ok(())
    }

    pub(super) fn file_owner(&self) -> Option<u32> {
        self.filesystem.map(|(owner, _)| owner)
    }

    pub(super) fn file_entry(&self, owner: u32) -> Option<u32> {
        self.filesystem
            .filter(|&(current, _)| current == owner)
            .map(|(_, entry)| entry)
    }

    pub(super) fn release(&mut self, owner: u32) {
        self.watches.retain(|_, watch| watch.owner() != owner);
        if self.file_owner() == Some(owner) {
            self.filesystem = None;
            self.file_changes.clear();
        }
    }
}

impl Context {
    pub fn register_file_callback(&self, owner: u32, entry: Option<u32>) -> Result<(), u32> {
        self.with(|s| {
            let state = &mut s.legacy_notifications;
            if owner == 0 || entry.is_some_and(|entry| entry < 0x1000) {
                return Err(87);
            }
            if state
                .file_owner()
                .is_some_and(|registered| registered != owner)
            {
                return Err(5);
            }
            let callback = entry.map(|entry| (owner, entry));
            if state.filesystem != callback {
                state.filesystem = callback;
                state.file_changes.clear();
            }
            Ok(())
        })
    }

    pub fn has_file_callback(&self) -> bool {
        self.0
            .file_callback
            .load(std::sync::atomic::Ordering::Acquire)
    }

    pub fn queue_file_change(&self, change: FileChange) -> Result<(), u32> {
        self.with(|s| {
            let state = &mut s.legacy_notifications;
            if state.filesystem.is_some() && state.file_changes.back() != Some(&change) {
                if state.file_changes.len() == MAX_FILE_CHANGES {
                    // Coalesce overflow into a shell-wide directory refresh.
                    state.file_changes.clear();
                    state.file_changes.push_back(FileChange {
                        event: 0x1000,
                        path: r"\".into(),
                        destination: None,
                    });
                } else {
                    state.file_changes.push_back(change);
                }
            }
            Ok(())
        })
    }

    pub fn take_file_change(&self, owner: u32) -> Result<Option<(u32, FileChange)>, u32> {
        self.with(|s| {
            let state = &mut s.legacy_notifications;
            Ok(state
                .file_entry(owner)
                .and_then(|entry| state.file_changes.pop_front().map(|event| (entry, event))))
        })
    }

    /// Snapshot the bounded, ordered handle set without consuming any alerts.
    pub fn user_alert_handles(&self) -> Result<Vec<u32>, u32> {
        self.with(|s| Ok(s.legacy_notifications.user_alerts.keys().copied().collect()))
    }

    pub fn set_user_alert(&self, handle: u32, app: String, deadline: u64) -> Result<u32, u32> {
        self.with(|s| {
            let state = &mut s.legacy_notifications;
            if !valid_name(&app, 1024) {
                return Err(87);
            }
            let handle = if handle == 0 {
                if state.user_alerts.len() >= MAX_USER_ALERTS || state.last_alert == LAST_ALERT {
                    return Err(8);
                }
                state.last_alert = (state.last_alert + 1).max(FIRST_ALERT);
                state.last_alert
            } else if state.user_alerts.contains_key(&handle) {
                handle
            } else {
                return Err(6);
            };
            state.user_alerts.insert(
                handle,
                Alert {
                    app: key(&app),
                    deadline,
                    handled: false,
                },
            );
            Ok(handle)
        })
    }

    pub fn acknowledge_user_alerts(&self, app: &str) -> Result<(), u32> {
        let now = self.filetime()?;
        let app = key(app);
        self.with(|s| {
            for alert in s.legacy_notifications.user_alerts.values_mut() {
                if alert.app == app && alert.deadline <= now {
                    alert.handled = true;
                }
            }
            Ok(())
        })
    }

    pub fn clear_user_alert(&self, handle: u32) -> Result<(), u32> {
        self.with(|s| {
            s.legacy_notifications
                .user_alerts
                .remove(&handle)
                .map(|_| ())
                .ok_or(6)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acknowledgement_marks_only_due_alerts_for_the_requested_app() {
        let services = Context::default();
        let now = services.filetime().unwrap();
        let due = services
            .set_user_alert(0, r"\Windows\Inbox.exe".into(), now)
            .unwrap();
        let future = services
            .set_user_alert(0, r"\Windows\Inbox.exe".into(), u64::MAX)
            .unwrap();
        let other = services
            .set_user_alert(0, r"\Windows\Calendar.exe".into(), now)
            .unwrap();
        services
            .acknowledge_user_alerts("/windows/inbox.exe")
            .unwrap();
        let snapshot = services.capture().unwrap();
        assert!(snapshot.legacy_notifications.user_alerts[&due].handled);
        assert!(!snapshot.legacy_notifications.user_alerts[&future].handled);
        assert!(!snapshot.legacy_notifications.user_alerts[&other].handled);
        services.clear_user_alert(due).unwrap();
        assert_eq!(services.clear_user_alert(due), Err(6));
    }
}
