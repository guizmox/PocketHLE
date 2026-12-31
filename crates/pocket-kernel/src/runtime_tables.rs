//! Runtime allocation state. Snapshot tags remain independent of these types.
use super::message_queue::{QueueHandleError, QueueOptions};
use super::{
    vfs::FindEntry, LoadedModule, MODULE_REGION_BASE, MODULE_REGION_END, MODULE_REGION_STRIDE,
};
use std::collections::{HashMap, VecDeque};

#[derive(Default)]
pub struct FileSearches {
    pub(super) remaining: HashMap<u32, VecDeque<FindEntry>>,
    pub(super) next: u32,
}
impl FileSearches {
    pub fn open(&mut self, entries: VecDeque<FindEntry>) -> u32 {
        let handle = 0xDEAD_F000u32.saturating_add(self.next);
        self.next = self.next.wrapping_add(1);
        self.remaining.insert(handle, entries);
        handle
    }
    pub fn is_empty(&self) -> bool {
        self.remaining.is_empty()
    }
    pub fn contains(&self, handle: u32) -> bool {
        self.remaining.contains_key(&handle)
    }
    /// Only advance once the guest output buffer has been written successfully.
    pub fn peek(&self, handle: u32) -> Option<&FindEntry> {
        self.remaining.get(&handle)?.front()
    }
    pub fn advance(&mut self, handle: u32) {
        if let Some(q) = self.remaining.get_mut(&handle) {
            q.pop_front();
        }
    }
    pub fn close(&mut self, handle: u32) -> bool {
        self.remaining.remove(&handle).is_some()
    }
}

#[derive(Clone)]
pub struct ModuleSlots {
    pub(super) next: u32,
    pub(super) free: Vec<u32>,
}
impl Default for ModuleSlots {
    fn default() -> Self {
        Self {
            next: MODULE_REGION_BASE,
            free: Vec::new(),
        }
    }
}
impl ModuleSlots {
    pub fn high_water_mark(&self) -> u32 {
        self.next
    }
    pub fn recycled(&self) -> &[u32] {
        &self.free
    }
    pub fn candidate(&self) -> Option<u32> {
        let slot = self.free.last().copied().unwrap_or(self.next);
        (slot.checked_add(MODULE_REGION_STRIDE)? <= MODULE_REGION_END).then_some(slot)
    }
    /// Reserve only after mapping succeeds. A stale plan cannot consume another slot.
    pub fn commit(&mut self, slot: u32) -> bool {
        if self.candidate() != Some(slot) {
            return false;
        }
        if self.free.pop().is_none() {
            self.next += MODULE_REGION_STRIDE;
        }
        true
    }
    pub(super) fn recycle(&mut self, slot: u32) {
        self.free.push(slot);
    }
}
impl LoadedModule {
    pub fn retain(&mut self) {
        self.refcount = self.refcount.saturating_add(1);
    }
    /// Data-file loads must report insufficient memory on overflow.
    pub fn try_retain(&mut self) -> bool {
        let Some(next) = self.refcount.checked_add(1) else {
            return false;
        };
        self.refcount = next;
        true
    }
    pub fn release_reference(&mut self) -> bool {
        let Some(next) = self.refcount.checked_sub(1) else {
            return false;
        };
        self.refcount = next;
        true
    }
}
pub(super) struct DeviceSubscriptions {
    pub(super) queues: HashMap<u32, u32>,
    pub(super) next: u32,
}
impl Default for DeviceSubscriptions {
    fn default() -> Self {
        Self {
            queues: HashMap::new(),
            next: 0xda80_0000,
        }
    }
}
impl DeviceSubscriptions {
    fn subscribe(&mut self, queue: u32) -> Option<u32> {
        if self.next >= 0xda90_0000 || self.queues.len() >= 1024 {
            return None;
        }
        let handle = self.next;
        self.next += 1;
        self.queues.insert(handle, queue);
        Some(handle)
    }
}
impl super::KernelState {
    pub fn subscribe_device(&mut self, queue: u32) -> Option<u32> {
        self.device_subscriptions.subscribe(queue)
    }
    pub fn unsubscribe_device(&mut self, handle: u32) -> bool {
        self.device_subscriptions.queues.remove(&handle).is_some()
    }
    /// Reserve zero for failure and keep the next handle above all live
    /// handles, including after a checkpoint restore. Publish only on success.
    fn queue_handle_pair(&self) -> Result<(u32, u32), QueueHandleError> {
        let handle = self.next_msg_queue_handle;
        let next = handle.checked_add(1).ok_or(QueueHandleError::Exhausted)?;
        Ok((handle, next))
    }

    /// Create a message queue, or join the live one of that name. The flag
    /// reports that it already existed.
    pub fn create_message_queue(
        &mut self,
        name: Option<String>,
        options: QueueOptions,
    ) -> Result<(u32, bool), QueueHandleError> {
        let (handle, next) = self.queue_handle_pair()?;
        let (end, existed) = self
            .object_handles
            .with_queues(|queues, pid| queues.create((pid, handle), name, options));
        self.next_msg_queue_handle = next;
        self.msg_queues.insert(handle, end);
        Ok((handle, existed))
    }

    /// Open an end of the queue behind `source`, a handle of process `pid`.
    pub fn open_message_queue(
        &mut self,
        pid: u32,
        source: u32,
        read_access: bool,
    ) -> Result<u32, QueueHandleError> {
        let (handle, next) = self.queue_handle_pair()?;
        let end = self
            .object_handles
            .with_queues(|queues, own| queues.open((own, handle), (pid, source), read_access))
            .ok_or(QueueHandleError::InvalidSource)?;
        self.next_msg_queue_handle = next;
        self.msg_queues.insert(handle, end);
        Ok(handle)
    }

    pub fn close_message_queue(&mut self, handle: u32) -> bool {
        if self.msg_queues.remove(&handle).is_none() {
            return false;
        }
        self.object_handles
            .with_queues(|queues, pid| queues.close((pid, handle)));
        self.power_notifications.close_queue(handle);
        self.device_subscriptions.queues.retain(|_, q| *q != handle);
        true
    }
}
#[test]
fn rejected_subscription_does_not_consume_a_handle() {
    let mut devices = DeviceSubscriptions::default();
    let first = devices.next;
    for _ in 0..1024 {
        assert!(devices.subscribe(7).is_some());
    }
    assert_eq!(devices.subscribe(7), None);
    devices.queues.remove(&first);
    assert_eq!(devices.subscribe(8), Some(first + 1024));
    devices.next = 0xda90_0000;
    devices.queues.clear();
    assert_eq!(devices.subscribe(9), None);
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn snapshot_preserves_search_cursor_and_reusable_dll_slot() {
        let mut state = crate::test_support::fresh_kernel();
        let handle = state.searches.open(VecDeque::new());
        let slot = state.module_slots.candidate().unwrap();
        assert!(state.module_slots.commit(slot));
        state.module_slots.recycle(slot);
        let saved = state.capture_snapshot().unwrap();
        let mut restored = crate::test_support::fresh_kernel();
        saved.restore(&mut restored).unwrap();
        assert!(restored.searches.close(handle));
        assert_eq!(restored.searches.open(VecDeque::new()), handle + 1);
        assert!(restored.module_slots.commit(slot));
        assert_eq!(
            restored.module_slots.candidate(),
            Some(slot + MODULE_REGION_STRIDE)
        );
    }
    #[test]
    fn closing_a_queue_drops_only_its_subscriptions() {
        let mut state = crate::test_support::fresh_kernel();
        let mut register = || {
            let (h, _) = state
                .create_message_queue(
                    None,
                    crate::message_queue::QueueOptions {
                        flags: 0,
                        max_messages: 1,
                        max_message_size: 4,
                        read_access: true,
                    },
                )
                .unwrap();
            (h, state.subscribe_device(h).unwrap())
        };
        let (a, first) = register();
        let (_, second) = register();
        assert!(state.close_message_queue(a));
        assert!(!state.close_message_queue(a));
        assert!(!state.unsubscribe_device(first));
        assert!(state.unsubscribe_device(second));
    }
    #[test]
    fn failed_plans_leave_recycled_slots_intact() {
        let mut slots = ModuleSlots::default();
        let first = slots.candidate().unwrap();
        assert!(slots.commit(first));
        let second = slots.candidate().unwrap();
        slots.recycle(first);
        assert!(!slots.commit(second));
        assert!(slots.commit(first));
        assert_eq!(slots.candidate(), Some(second));
    }
    #[test]
    fn exhausted_region_accepts_recycled_slots() {
        let mut slots = ModuleSlots::default();
        while let Some(slot) = slots.candidate() {
            assert!(slots.commit(slot));
        }
        assert_eq!(slots.high_water_mark(), MODULE_REGION_END);
        slots.recycle(MODULE_REGION_BASE);
        assert!(slots.commit(MODULE_REGION_BASE));
        assert_eq!(slots.candidate(), None);
    }
    #[test]
    fn exhausted_search_is_valid_until_closed() {
        let mut searches = FileSearches::default();
        let a = searches.open(VecDeque::new());
        let b = searches.open(VecDeque::new());
        assert_eq!(a, 0xDEAD_F000);
        assert!(searches.peek(a).is_none());
        assert!(searches.close(a));
        assert!(!searches.close(a));
        assert!(searches.contains(b));
    }
}
