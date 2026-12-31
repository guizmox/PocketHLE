//! Windows CE point-to-point message queues.
//!
//! A handle is one end of a queue, for reading or for writing. Processes meet
//! through the queue name or through `OpenMsgQueue`. The queue stays here and
//! counts its ends. Handles stay in each process's `KernelState`.
#[path = "message_queue_snapshot.rs"]
mod snapshot;
pub(crate) use snapshot::{read_queues, QueueLinks};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, Weak};

/// `MSGQUEUE_ALLOW_BROKEN`: keep working while the other side is absent.
pub const ALLOW_BROKEN: u32 = 2;
/// Per-queue host limits, including empty messages and guest-bounded queues.
const MAX_ENTRIES: usize = 65_536;
const MAX_QUEUED_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug)]
pub struct QueueOptions {
    pub flags: u32,
    /// Zero means no limit.
    pub max_messages: u32,
    pub max_message_size: u32,
    pub read_access: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueueHandleError {
    Exhausted,
    InvalidSource,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PushError {
    TooLarge,
    Full,
    HostLimit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueueInfo {
    pub flags: u32,
    pub max_messages: u32,
    pub max_message_size: u32,
    pub messages: u32,
    pub peak_messages: u32,
    pub readers: u16,
    pub writers: u16,
}

#[derive(Clone, Debug, Default)]
struct State {
    messages: VecDeque<Vec<u8>>,
    bytes: usize,
    /// Alert messages form a prefix of `messages`.
    alerts: usize,
    peak: u32,
    // Every live end holds an Arc. Narrow only at the MSGQUEUEINFO boundary.
    readers: usize,
    writers: usize,
    writer_seen: bool,
}

impl State {
    fn take_front(&mut self) -> Option<(Vec<u8>, bool)> {
        let message = self.messages.pop_front()?;
        self.bytes -= message.len();
        let alert = self.alerts != 0;
        self.alerts = self.alerts.saturating_sub(1);
        Some((message, alert))
    }
}

/// A short buffer leaves the head available for the next reader.
#[derive(Debug, PartialEq, Eq)]
pub enum ReadResult {
    Empty,
    TooSmall,
    Copied,
}

#[derive(Debug)]
struct Queue {
    /// Process and handle that created the queue. Links its ends on restore.
    identity: (u32, u32),
    name: Option<String>,
    flags: u32,
    max_messages: u32,
    max_message_size: u32,
    state: Mutex<State>,
}

impl Queue {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// One open end. Dropping it disconnects that side, including on process exit.
#[derive(Debug)]
pub struct MsgQueue {
    slot: Arc<()>,
    queue: Arc<Queue>,
    read_access: bool,
}

/// Checkpoint copy. It must not follow later changes to the live queue.
impl Clone for MsgQueue {
    fn clone(&self) -> Self {
        let mut state = self.queue.lock().clone();
        state.readers = usize::from(self.read_access);
        state.writers = usize::from(!self.read_access);
        Self {
            slot: Arc::new(()),
            queue: Arc::new(Queue {
                identity: self.queue.identity,
                name: self.queue.name.clone(),
                flags: self.queue.flags,
                max_messages: self.queue.max_messages,
                max_message_size: self.queue.max_message_size,
                state: Mutex::new(state),
            }),
            read_access: self.read_access,
        }
    }
}

impl Drop for MsgQueue {
    fn drop(&mut self) {
        let mut state = self.queue.lock();
        let side = if self.read_access {
            &mut state.readers
        } else {
            &mut state.writers
        };
        *side -= 1;
    }
}

impl MsgQueue {
    pub fn new(name: Option<String>, options: QueueOptions) -> Self {
        Self::create((0, 0), name, options)
    }

    fn create(identity: (u32, u32), name: Option<String>, options: QueueOptions) -> Self {
        Self::connect(
            Arc::new(Queue {
                identity,
                name,
                flags: options.flags,
                max_messages: options.max_messages,
                max_message_size: options.max_message_size.max(1),
                state: Mutex::default(),
            }),
            options.read_access,
        )
    }

    fn connect(queue: Arc<Queue>, read_access: bool) -> Self {
        let mut state = queue.lock();
        if read_access {
            state.readers += 1;
        } else {
            state.writers += 1;
            state.writer_seen = true;
        }
        drop(state);
        Self {
            slot: Arc::new(()),
            queue,
            read_access,
        }
    }

    pub fn read_access(&self) -> bool {
        self.read_access
    }
    pub fn name(&self) -> Option<&str> {
        self.queue.name.as_deref()
    }
    pub fn len(&self) -> usize {
        self.queue.lock().messages.len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// Copy the head while holding the queue lock. A failed transfer leaves
    /// both the payload and its priority intact. The callback must not reenter.
    pub fn try_read<E>(
        &self,
        capacity: usize,
        copy: impl FnOnce(&[u8], bool) -> Result<(), E>,
    ) -> Result<ReadResult, E> {
        let mut state = self.queue.lock();
        let Some(message) = state.messages.front() else {
            return Ok(ReadResult::Empty);
        };
        if message.len() > capacity {
            return Ok(ReadResult::TooSmall);
        }
        copy(message, state.alerts != 0)?;
        state.take_front();
        Ok(ReadResult::Copied)
    }
    /// Take the next message and whether it was sent as an alert.
    pub fn pop(&self) -> Option<(Vec<u8>, bool)> {
        let mut state = self.queue.lock();
        state.take_front()
    }
    /// Alerts are read before ordinary messages.
    pub fn push(&self, message: Vec<u8>, alert: bool) -> Result<(), PushError> {
        let mut state = self.queue.lock();
        self.check_capacity(&state, message.len())?;
        state.bytes += message.len();
        if alert {
            let position = state.alerts;
            state.messages.insert(position, message);
            state.alerts += 1;
        } else {
            state.messages.push_back(message);
        }
        state.peak = state.peak.max(state.messages.len() as u32);
        Ok(())
    }

    /// Avoid allocating a guest buffer before the queue can accept it.
    pub fn can_push(&self, size: usize) -> Result<(), PushError> {
        self.check_capacity(&self.queue.lock(), size)
    }

    fn check_capacity(&self, state: &State, size: usize) -> Result<(), PushError> {
        if size > self.queue.max_message_size as usize {
            return Err(PushError::TooLarge);
        }
        if size > MAX_QUEUED_BYTES {
            return Err(PushError::HostLimit);
        }
        if self.queue.max_messages != 0 && state.messages.len() >= self.queue.max_messages as usize
        {
            return Err(PushError::Full);
        }
        if state.messages.len() >= MAX_ENTRIES || size > MAX_QUEUED_BYTES - state.bytes {
            return Err(PushError::HostLimit);
        }
        Ok(())
    }

    /// The other side is absent and the queue does not tolerate that.
    ///
    /// A reader only reports a writer that left. Notification services write
    /// without a handle, so a reader that never saw a writer keeps waiting.
    pub fn disconnected(&self) -> bool {
        let state = self.queue.lock();
        self.queue.flags & ALLOW_BROKEN == 0
            && if self.read_access {
                state.writer_seen && state.writers == 0
            } else {
                state.readers == 0
            }
    }

    /// Whether a wait on this handle is satisfied.
    pub fn signalled(&self) -> bool {
        if self.disconnected() {
            return true;
        }
        let state = self.queue.lock();
        if self.read_access {
            !state.messages.is_empty()
        } else {
            self.check_capacity(&state, 0) != Err(PushError::Full)
        }
    }

    pub fn info(&self) -> QueueInfo {
        let state = self.queue.lock();
        QueueInfo {
            flags: self.queue.flags,
            max_messages: self.queue.max_messages,
            max_message_size: self.queue.max_message_size,
            messages: state.messages.len() as u32,
            peak_messages: state.peak,
            readers: u16::try_from(state.readers).unwrap_or(u16::MAX),
            writers: u16::try_from(state.writers).unwrap_or(u16::MAX),
        }
    }
}

/// Every open end on the device, by process and handle.
#[derive(Debug, Default)]
pub(crate) struct Directory(HashMap<(u32, u32), Slot>);

/// A peer keeps the queue alive, never the source handle.
#[derive(Debug)]
struct Slot {
    owner: Weak<()>,
    queue: Weak<Queue>,
}
impl Slot {
    fn upgrade(&self) -> Option<Arc<Queue>> {
        let _owner = self.owner.upgrade()?;
        self.queue.upgrade()
    }
}
impl Directory {
    fn live(&self) -> impl Iterator<Item = Arc<Queue>> + '_ {
        self.0.values().filter_map(Slot::upgrade)
    }
    fn register(&mut self, slot: (u32, u32), end: &MsgQueue) {
        self.0.retain(|_, queue| queue.owner.strong_count() != 0);
        self.insert(slot, end);
    }
    fn insert(&mut self, slot: (u32, u32), end: &MsgQueue) {
        self.0.insert(
            slot,
            Slot {
                owner: Arc::downgrade(&end.slot),
                queue: Arc::downgrade(&end.queue),
            },
        );
    }
    /// Create a queue or join the live one of that name. The options of the
    /// first caller stay in force.
    pub(crate) fn create(
        &mut self,
        slot: (u32, u32),
        name: Option<String>,
        options: QueueOptions,
    ) -> (MsgQueue, bool) {
        let existing = name
            .as_ref()
            .and_then(|name| self.live().find(|queue| queue.name.as_ref() == Some(name)));
        let joined = existing.is_some();
        let end = match existing {
            Some(queue) => MsgQueue::connect(queue, options.read_access),
            None => MsgQueue::create(slot, name, options),
        };
        self.register(slot, &end);
        (end, joined)
    }
    /// Open another end of the queue behind a handle of any process.
    pub(crate) fn open(
        &mut self,
        slot: (u32, u32),
        source: (u32, u32),
        read_access: bool,
    ) -> Option<MsgQueue> {
        let queue = self.0.get(&source)?.upgrade()?;
        let end = MsgQueue::connect(queue, read_access);
        self.register(slot, &end);
        Some(end)
    }
    pub(crate) fn retire(&mut self, pid: u32) {
        self.0.retain(|&(owner, _), _| owner != pid);
    }
    pub(crate) fn close(&mut self, slot: (u32, u32)) {
        self.0.remove(&slot);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const READ: QueueOptions = QueueOptions {
        flags: 0,
        max_messages: 2,
        max_message_size: 4,
        read_access: true,
    };
    const WRITE: QueueOptions = QueueOptions {
        read_access: false,
        ..READ
    };

    #[test]
    fn closing_excess_endpoints_keeps_the_last_peer_connected() {
        let reader = MsgQueue::new(None, READ);
        let writer = MsgQueue::connect(reader.queue.clone(), false);
        for read_access in [true, false] {
            let extra: Vec<_> = (0..u16::MAX)
                .map(|_| MsgQueue::connect(reader.queue.clone(), read_access))
                .collect();
            let info = reader.info();
            assert_eq!(
                if read_access {
                    info.readers
                } else {
                    info.writers
                },
                u16::MAX
            );
            drop(extra);
            let info = reader.info();
            assert_eq!((info.readers, info.writers), (1, 1));
            assert!(!writer.disconnected() && !reader.disconnected());
        }
    }

    #[test]
    fn named_ends_share_messages_across_processes_and_report_a_lost_peer() {
        let mut device = Directory::default();
        let (reader, joined) = device.create((1, 10), Some("q".into()), READ);
        assert!(!joined && !reader.disconnected() && !reader.signalled());
        let (writer, joined) = device.create((2, 10), Some("q".into()), WRITE);
        assert!(joined && writer.signalled());
        writer.push(vec![1], false).unwrap();
        writer.push(vec![2], true).unwrap();
        assert_eq!(writer.push(vec![3], false), Err(PushError::Full));
        assert_eq!(writer.push(vec![0; 5], false), Err(PushError::TooLarge));
        assert!(!writer.signalled() && reader.signalled());
        assert_eq!(reader.pop(), Some((vec![2], true)));
        drop(writer);
        assert!(device.open((3, 5), (2, 10), false).is_none());
        assert!(reader.disconnected() && reader.signalled());
        assert_eq!(reader.pop(), Some((vec![1], false)));
        let info = reader.info();
        assert_eq!((info.readers, info.writers), (1, 0));
        assert_eq!((info.messages, info.peak_messages), (0, 2));

        let writer = device.open((3, 1), (1, 10), false).unwrap();
        assert!(!reader.disconnected());
        drop(reader);
        assert!(writer.disconnected());
        drop(writer);
        assert!(!device.create((4, 1), Some("q".into()), READ).1);
    }

    #[test]
    fn a_broken_queue_and_an_unlimited_queue_keep_accepting() {
        let mut device = Directory::default();
        let options = QueueOptions {
            flags: ALLOW_BROKEN,
            max_messages: 0,
            ..WRITE
        };
        let (writer, _) = device.create((1, 1), None, options);
        for byte in 0..100 {
            writer.push(vec![byte], false).unwrap();
        }
        assert!(!writer.disconnected() && writer.signalled());
    }

    #[test]
    fn a_checkpoint_is_detached_and_its_ends_meet_again() {
        let mut device = Directory::default();
        let (reader, _) = device.create((1, 1), None, READ);
        let writer = device.open((2, 1), (1, 1), false).unwrap();
        writer.push(vec![7], true).unwrap();
        let mut saved: Vec<_> = [&reader, &writer]
            .map(|end| {
                let queues = HashMap::from([(1, end.clone())]);
                let links = QueueLinks::capture(&queues);
                (queues, links)
            })
            .into();
        writer.push(vec![8], false).unwrap();

        let mut restored = Directory::default();
        for (index, (queues, links)) in saved.iter_mut().enumerate() {
            let bytes = serde_json::to_vec(queues).unwrap();
            *queues = serde_json::from_slice(&bytes).unwrap();
            let pid = index as u32 + 1;
            links.prepare(pid, queues, 2).unwrap();
            restored.relink(pid, queues).unwrap();
        }
        let (reader, writer) = (&saved[0].0[&1], &saved[1].0[&1]);
        assert_eq!((reader.info().readers, reader.info().writers), (1, 1));
        writer.push(vec![9], false).unwrap();
        assert_eq!(reader.pop(), Some((vec![7], true)));
        assert_eq!(reader.pop(), Some((vec![9], false)));
    }

    #[test]
    fn host_limits_apply_even_to_empty_messages_and_large_guest_limits() {
        for max_messages in [0, u32::MAX] {
            let queue = MsgQueue::new(
                None,
                QueueOptions {
                    max_messages,
                    max_message_size: u32::MAX,
                    ..READ
                },
            );
            queue.push(vec![1], true).unwrap();
            assert_eq!(queue.can_push(MAX_QUEUED_BYTES), Err(PushError::HostLimit));
            assert_eq!(
                queue.try_read(1, |_, _| Err("copy failed")),
                Err("copy failed")
            );
            assert_eq!(queue.pop(), Some((vec![1], true)));
            assert_eq!(queue.can_push(MAX_QUEUED_BYTES), Ok(()));
            for _ in 0..MAX_ENTRIES {
                queue.push(Vec::new(), false).unwrap();
            }
            assert_eq!(queue.push(Vec::new(), false), Err(PushError::HostLimit));
            queue.pop();
            queue.push(Vec::new(), false).unwrap();
        }
    }
}
