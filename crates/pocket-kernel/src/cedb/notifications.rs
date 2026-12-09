//! Device-local delivery of the original CEDB window messages.
use super::generic::Guid;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};

const QUEUE_LIMIT: usize = 256;
pub const EXTENDED_MESSAGE: u32 = 0x03fd;
pub const EXTENDED_SIZE: u32 = 36;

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

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ExtendedRequest {
    pub heap: u32,
    pub param: u32,
}

#[derive(Debug, Eq, PartialEq)]
pub enum Notification {
    Legacy((u32, u32, u32, u32)),
    Extended {
        window: u32,
        request: ExtendedRequest,
        payload: [u8; EXTENDED_SIZE as usize],
    },
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct ProcessNotifications {
    subscriptions: BTreeMap<u32, Subscription>,
    pending: VecDeque<Delivery>,
    extended: BTreeMap<u32, ExtendedRequest>,
    allocated: BTreeMap<u32, (u32, u32)>,
}

impl ProcessNotifications {
    pub(crate) fn subscribe(
        &mut self,
        handle: u32,
        window: u32,
        volume: Guid,
        database: u32,
        request: Option<ExtendedRequest>,
    ) {
        self.subscriptions.insert(
            handle,
            Subscription {
                window,
                volume,
                database,
            },
        );
        if let Some(request) = request {
            self.extended.insert(handle, request);
        }
    }

    pub(crate) fn remove(&mut self, handle: u32) {
        self.subscriptions.remove(&handle);
        self.extended.remove(&handle);
        self.pending.retain(|delivery| delivery.handle != handle);
    }

    pub(crate) fn remove_window(&mut self, window: u32) -> Vec<u32> {
        self.subscriptions.retain(|_, sub| sub.window != window);
        self.extended
            .retain(|handle, _| self.subscriptions.contains_key(handle));
        self.pending
            .retain(|delivery| self.subscriptions.contains_key(&delivery.handle));
        let mut released = Vec::new();
        self.allocated.retain(|&pointer, (owner, _)| {
            if *owner != window {
                return true;
            }
            released.push(pointer);
            false
        });
        released
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.subscriptions.is_empty() && self.allocated.is_empty()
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

    pub(crate) fn drain(&mut self, capacity: usize) -> Vec<Notification> {
        self.pending
            .drain(..capacity.min(self.pending.len()))
            .map(|notice| {
                let sub = &self.subscriptions[&notice.handle];
                if let Some(&request) = self.extended.get(&notice.handle) {
                    let mut payload = [0; EXTENDED_SIZE as usize];
                    payload[..4].copy_from_slice(&EXTENDED_SIZE.to_le_bytes());
                    payload[4..8].copy_from_slice(&request.param.to_le_bytes());
                    payload[8..12].copy_from_slice(&notice.change.message().to_le_bytes());
                    payload[12..28].copy_from_slice(&sub.volume);
                    payload[28..32].copy_from_slice(&notice.object.to_le_bytes());
                    payload[32..36].copy_from_slice(&sub.database.to_le_bytes());
                    return Notification::Extended {
                        window: sub.window,
                        request,
                        payload,
                    };
                }
                Notification::Legacy((
                    sub.window,
                    notice.change.message(),
                    notice.object,
                    sub.database,
                ))
            })
            .collect()
    }

    pub(crate) fn record_allocation(&mut self, pointer: u32, window: u32, heap: u32) -> bool {
        if self.allocated.len() >= QUEUE_LIMIT {
            return false;
        }
        self.allocated.insert(pointer, (window, heap));
        true
    }

    pub(crate) fn owns(&self, pointer: u32) -> bool {
        self.allocated.contains_key(&pointer)
    }

    pub(crate) fn free(&mut self, pointer: u32, heap: u32) -> bool {
        if self.allocated.get(&pointer).is_none_or(|&(_, h)| h != heap) {
            return false;
        }
        self.allocated.remove(&pointer);
        true
    }

    pub(crate) fn validate(
        &self,
        cursors: &std::collections::HashMap<u32, super::generic::Cursor>,
        windows: &std::collections::HashMap<u32, u32>,
        heap_size: impl Fn(u32) -> Option<u32>,
    ) -> Result<(), String> {
        if self.subscriptions.len() > 64
            || self.pending.len() > QUEUE_LIMIT
            || self.allocated.len() > QUEUE_LIMIT
            || self
                .extended
                .keys()
                .any(|h| !self.subscriptions.contains_key(h))
            || self.allocated.iter().any(|(&pointer, &(window, _))| {
                !windows.contains_key(&window) || heap_size(pointer) != Some(EXTENDED_SIZE)
            })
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

pub(crate) fn read_snapshot_record(
    header: pocket_snapshot::fields::Header,
    input: &mut dyn std::io::Read,
) -> std::io::Result<ProcessNotifications> {
    use pocket_snapshot::fields;
    match header.version {
        1 => {
            #[derive(Deserialize)]
            struct Legacy {
                subscriptions: BTreeMap<u32, Subscription>,
                pending: VecDeque<Delivery>,
            }
            let Legacy {
                subscriptions,
                pending,
            } = fields::read_value(header, input)?;
            Ok(ProcessNotifications {
                subscriptions,
                pending,
                ..Default::default()
            })
        }
        2 => fields::read_value(header, input),
        _ => Err(fields::version(
            0x031c,
            "cedb_notifications",
            header.version,
        )),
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
        table.subscribe_cedb(handle, 42, system, 2, None);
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
        assert!(saved
            .validate(&cursors, &Default::default(), |_| None)
            .is_err());
        saved
            .validate(&cursors, &[(42, 0x10000)].into(), |_| None)
            .unwrap();

        let restored = HandleTable::default();
        restored.restore_cedb_notifications(saved).unwrap();
        assert_eq!(
            restored.drain_cedb(1),
            [Notification::Legacy((42, 0x0401, 3, 2))]
        );
        restored.publish_cedb(None, system, 2, 3, Change::Deleted);
        restored.remove_cedb_window(42);
        assert!(restored.drain_cedb(1).is_empty());
    }

    #[test]
    fn notification_snapshot_loads_both_payload_versions() {
        use pocket_snapshot::fields;

        let mut saved = ProcessNotifications::default();
        let handle = 0xe300_0001;
        saved.subscribe(handle, 42, [0; 16], 2, None);
        saved.publish(None, [0; 16], 2, 3, Change::Created);
        let legacy = (&saved.subscriptions, &saved.pending);
        let header = fields::field(0x031c, 1, &legacy).unwrap();
        let mut wire = Vec::new();
        fields::write_value(&mut wire, header, &legacy).unwrap();
        let mut restored = read_snapshot_record(header, &mut &wire[12..]).unwrap();
        assert_eq!(
            restored.drain(1),
            [Notification::Legacy((42, 0x0401, 3, 2))]
        );

        saved
            .extended
            .insert(handle, ExtendedRequest { heap: 7, param: 9 });
        assert!(saved.record_allocation(0x1000, 42, 7));
        let header = fields::field(0x031c, 2, &saved).unwrap();
        wire.clear();
        fields::write_value(&mut wire, header, &saved).unwrap();
        let mut restored = read_snapshot_record(header, &mut &wire[12..]).unwrap();
        assert_eq!(restored.drain(1), saved.drain(1));
        assert_eq!(restored.remove_window(42), [0x1000]);
    }
}
