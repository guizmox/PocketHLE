//! Device-local delivery of the original CEDB window messages.
use super::generic::Guid;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};

const QUEUE_LIMIT: usize = 256;

#[derive(Clone, Copy, Serialize, Deserialize)]
pub enum Change {
    Created,
    Deleted,
    Modified,
}

impl Change {
    fn message(self) -> u32 {
        match self {
            Self::Created => 0x0401,
            Self::Deleted => 0x0403,
            Self::Modified => 0x0406,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Subscription {
    window: u32,
    volume: Guid,
    database: u32,
}

#[derive(Clone, Serialize, Deserialize)]
struct Delivery {
    handle: u32,
    change: Change,
    object: u32,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct ProcessNotifications {
    subscriptions: BTreeMap<u32, Subscription>,
    pending: VecDeque<Delivery>,
}

impl ProcessNotifications {
    pub(crate) fn subscribe(&mut self, handle: u32, window: u32, volume: Guid, database: u32) {
        self.subscriptions.insert(
            handle,
            Subscription {
                window,
                volume,
                database,
            },
        );
    }

    pub(crate) fn remove(&mut self, handle: u32) {
        self.subscriptions.remove(&handle);
        self.pending.retain(|delivery| delivery.handle != handle);
    }

    pub(crate) fn remove_window(&mut self, window: u32) {
        self.subscriptions.retain(|_, sub| sub.window != window);
        self.pending
            .retain(|delivery| self.subscriptions.contains_key(&delivery.handle));
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.subscriptions.is_empty()
    }

    pub(crate) fn publish(
        &mut self,
        source: Option<u32>,
        volume: Guid,
        database: u32,
        object: u32,
        change: Change,
    ) {
        let capacity = QUEUE_LIMIT.saturating_sub(self.pending.len());
        self.pending.extend(
            self.subscriptions
                .iter()
                .filter(|&(&handle, sub)| {
                    Some(handle) != source && sub.volume == volume && sub.database == database
                })
                .take(capacity)
                .map(|(&handle, _)| Delivery {
                    handle,
                    change,
                    object,
                }),
        );
    }

    pub(crate) fn drain(&mut self, capacity: usize) -> Vec<(u32, u32, u32, u32)> {
        self.pending
            .drain(..capacity.min(self.pending.len()))
            .map(|notice| {
                let sub = &self.subscriptions[&notice.handle];
                (
                    sub.window,
                    notice.change.message(),
                    notice.object,
                    sub.database,
                )
            })
            .collect()
    }

    pub(crate) fn validate(
        &self,
        cursors: &std::collections::HashMap<u32, super::generic::Cursor>,
        windows: &std::collections::HashMap<u32, u32>,
    ) -> Result<(), String> {
        if self.subscriptions.len() > 64
            || self.pending.len() > QUEUE_LIMIT
            || self.subscriptions.iter().any(|(handle, sub)| {
                !windows.contains_key(&sub.window)
                    || cursors.get(handle).is_none_or(|cursor| {
                        cursor.volume != sub.volume || cursor.database != sub.database
                    })
            })
            || self
                .pending
                .iter()
                .any(|n| n.object == 0 || !self.subscriptions.contains_key(&n.handle))
        {
            return Err("invalid CEDB window notifications".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        cedb::generic::{Cursor, Sort},
        handles::HandleTable,
    };

    #[test]
    fn pending_record_change_survives_restore_and_window_removal_cancels_delivery() {
        let system = [0; 16];
        let table = HandleTable::default();
        let handle = 0xe300_0001;
        table.subscribe_cedb(handle, 42, system, 2);
        table.publish_cedb(None, system, 2, 3, Change::Created);
        let saved = table.capture_cedb_notifications().unwrap();
        let cursors = [(
            handle,
            Cursor {
                volume: system,
                database: 2,
                record: None,
                autoincrement: false,
                sort: Sort::default(),
            },
        )]
        .into();
        assert!(saved.validate(&cursors, &Default::default()).is_err());
        saved.validate(&cursors, &[(42, 0x10000)].into()).unwrap();

        let restored = HandleTable::default();
        restored.restore_cedb_notifications(saved).unwrap();
        assert_eq!(restored.drain_cedb(1), [(42, 0x0401, 3, 2)]);
        restored.publish_cedb(None, system, 2, 3, Change::Deleted);
        restored.remove_cedb_window(42);
        assert!(restored.drain_cedb(1).is_empty());
    }
}
