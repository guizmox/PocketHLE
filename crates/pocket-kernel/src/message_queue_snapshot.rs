//! CE message queue records and device-wide reconstruction.
use super::*;
use pocket_snapshot::fields::{self, Header};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Payload of the original snapshot record. Keep its field order.
#[derive(Serialize, Deserialize)]
struct SavedEnd {
    name: Option<String>,
    max_messages: u32,
    max_message_size: u32,
    read_access: bool,
    messages: VecDeque<Vec<u8>>,
}
impl From<&MsgQueue> for SavedEnd {
    fn from(end: &MsgQueue) -> Self {
        Self {
            name: end.queue.name.clone(),
            max_messages: end.queue.max_messages,
            max_message_size: end.queue.max_message_size,
            read_access: end.read_access,
            messages: end.queue.lock().messages.clone(),
        }
    }
}
impl Serialize for MsgQueue {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        SavedEnd::from(self).serialize(serializer)
    }
}
impl<'de> Deserialize<'de> for MsgQueue {
    fn deserialize<D: serde::Deserializer<'de>>(decoder: D) -> Result<Self, D::Error> {
        Self::try_from(SavedEnd::deserialize(decoder)?).map_err(serde::de::Error::custom)
    }
}
impl TryFrom<SavedEnd> for MsgQueue {
    type Error = &'static str;
    fn try_from(saved: SavedEnd) -> Result<Self, Self::Error> {
        if saved.max_message_size == 0 {
            return Err("zero saved message size");
        }
        let count = saved.messages.len();
        if count > MAX_ENTRIES || (saved.max_messages != 0 && count > saved.max_messages as usize) {
            return Err("message queue exceeds entry limit");
        }
        let mut remaining = MAX_QUEUED_BYTES;
        for message in &saved.messages {
            if message.len() > saved.max_message_size as usize || message.len() > remaining {
                return Err("message queue exceeds payload limit");
            }
            remaining -= message.len();
        }

        let end = Self::new(
            saved.name,
            QueueOptions {
                flags: 0,
                max_messages: saved.max_messages,
                max_message_size: saved.max_message_size,
                read_access: saved.read_access,
            },
        );
        let mut state = end.queue.lock();
        state.bytes = MAX_QUEUED_BYTES - remaining;
        state.peak = saved.messages.len() as u32;
        state.messages = saved.messages;
        drop(state);
        Ok(end)
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
struct SavedLink {
    identity: (u32, u32),
    flags: u32,
    alerts: u32,
    peak: u32,
    writer_seen: bool,
}

/// A repeated handle must not silently overwrite an earlier endpoint or link.
#[derive(Deserialize)]
struct Endpoints(#[serde(deserialize_with = "unique_handles")] BTreeMap<u32, MsgQueue>);

fn unique_handles<'de, D, T>(decoder: D) -> Result<BTreeMap<u32, T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct Handles<T>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for Handles<T> {
        type Value = BTreeMap<u32, T>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("distinct message queue handles")
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            mut map: A,
        ) -> Result<Self::Value, A::Error> {
            let mut entries = BTreeMap::new();
            while let Some(handle) = map.next_key()? {
                if entries.contains_key(&handle) {
                    return Err(serde::de::Error::custom("duplicate message queue handle"));
                }
                entries.insert(handle, map.next_value()?);
            }
            Ok(entries)
        }
    }
    decoder.deserialize_map(Handles(std::marker::PhantomData))
}

pub(crate) fn read_queues(
    header: Header,
    input: &mut dyn std::io::Read,
) -> std::io::Result<HashMap<u32, MsgQueue>> {
    if header.version != 1 {
        return Err(fields::version(0x0905, "msg_queues", header.version));
    }
    let Endpoints(entries) = fields::read_value(header, input)?;
    Ok(entries.into_iter().collect())
}

/// Only an absent record denotes a legacy checkpoint. A present, empty map
/// must still cover every endpoint. The on-disk value remains a single map.
#[derive(Serialize, Deserialize)]
pub(crate) struct QueueLinks {
    #[serde(skip)]
    legacy: bool,
    #[serde(deserialize_with = "unique_handles")]
    links: BTreeMap<u32, SavedLink>,
}
impl QueueLinks {
    pub(crate) fn legacy() -> Self {
        Self {
            legacy: true,
            links: BTreeMap::new(),
        }
    }

    pub(crate) fn capture(queues: &HashMap<u32, MsgQueue>) -> Self {
        let links = queues
            .iter()
            .map(|(&handle, end)| {
                let state = end.queue.lock();
                (
                    handle,
                    SavedLink {
                        identity: end.queue.identity,
                        flags: end.queue.flags,
                        alerts: state.alerts as u32,
                        peak: state.peak,
                        writer_seen: state.writer_seen,
                    },
                )
            })
            .collect();
        Self {
            legacy: false,
            links,
        }
    }

    /// Work on detached checkpoint data before installing any process state.
    pub(crate) fn prepare(
        &self,
        pid: u32,
        queues: &mut HashMap<u32, MsgQueue>,
        next: u32,
    ) -> Result<(), String> {
        if next == 0 || queues.keys().any(|&h| h == 0 || h >= next) {
            return Err("invalid message queue handle sequence".into());
        }
        if !self.legacy && self.links.len() != queues.len() {
            return Err("message queue link count mismatch".into());
        }
        for (&handle, end) in queues {
            let queue = Arc::get_mut(&mut end.queue).ok_or("shared checkpoint endpoint")?;
            // Older independent handles must remain distinct, even for equal names.
            queue.identity = (pid, handle);
            if self.legacy {
                continue;
            }
            let link = self
                .links
                .get(&handle)
                .ok_or("missing message queue link")?;
            match link.identity {
                (0, 0) => {} // Standalone endpoint saved before identity assignment.
                (0, _) | (_, 0) => return Err("invalid message queue identity".into()),
                identity => queue.identity = identity,
            }
            let state = queue
                .state
                .get_mut()
                .map_err(|_| "poisoned checkpoint queue")?;
            let count = state.messages.len() as u32;
            if link.alerts > count
                || link.peak < count
                || link.peak as usize > MAX_ENTRIES
                || (queue.max_messages != 0 && link.peak > queue.max_messages)
                || (!end.read_access && !link.writer_seen)
            {
                return Err(format!(
                    "invalid message queue metadata for handle {handle:#x}"
                ));
            }
            queue.flags = link.flags;
            state.alerts = link.alerts as usize;
            state.peak = link.peak;
            state.writer_seen = link.writer_seen;
        }
        Ok(())
    }
}

impl Queue {
    /// Counts are reconstructed from live handles. Only persisted data must match.
    fn matches_checkpoint(&self, other: &Self) -> bool {
        if self.name != other.name
            || self.flags != other.flags
            || self.max_messages != other.max_messages
            || self.max_message_size != other.max_message_size
        {
            return false;
        }
        let left = self.lock();
        let right = other.lock();
        left.alerts == right.alerts
            && left.peak == right.peak
            && left.writer_seen == right.writer_seen
            && left.messages == right.messages
    }
}

impl Directory {
    /// Compare all copies before registering a single handle from this process.
    /// The caller holds the device handle lock throughout both passes.
    pub(crate) fn relink(
        &mut self,
        pid: u32,
        queues: &mut HashMap<u32, MsgQueue>,
    ) -> Result<(), String> {
        if queues.is_empty() {
            return Ok(());
        }
        let mut shared: HashMap<_, _> = self.live().map(|q| (q.identity, q)).collect();
        for end in queues.values() {
            let id = end.queue.identity;
            if id == (0, 0) {
                continue;
            }
            let peer = shared.entry(id).or_insert_with(|| end.queue.clone());
            if !Arc::ptr_eq(peer, &end.queue) && !peer.matches_checkpoint(&end.queue) {
                return Err(format!(
                    "inconsistent message queue copies for process {} handle {:#x}",
                    id.0, id.1
                ));
            }
        }
        self.0.retain(|_, slot| slot.owner.strong_count() != 0);
        for (&handle, end) in queues {
            if let Some(peer) = shared.get(&end.queue.identity) {
                if end.queue.identity != (0, 0) && !Arc::ptr_eq(peer, &end.queue) {
                    *end = MsgQueue::connect(peer.clone(), end.read_access);
                }
            }
            self.insert((pid, handle), end);
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "message_queue_snapshot_tests.rs"]
mod tests;
