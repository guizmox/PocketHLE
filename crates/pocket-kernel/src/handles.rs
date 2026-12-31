//! Process namespaces and system-wide object identities for owned handles.
use crate::vfs::VfsObject;
use std::collections::{HashMap, HashSet};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Mutex,
};

#[path = "handle_services.rs"]
mod services;

#[path = "handle_snapshot.rs"]
mod snapshot;
pub use snapshot::HandleSnapshot;

#[path = "device_handle_snapshot.rs"]
mod device_snapshot;
pub use device_snapshot::DeviceHandleSnapshot;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum HandleObject {
    Thread(usize),
    CurrentProcess,
    ChildProcess(u32),
    ChildThread(u32),
    Event(u32),
    Semaphore(u32),
    Mutex(u32),
    File(u32),
    Mapping(u32),
    Device(u32),
    RemoteThread(u32, usize),
    RemoteProcess(u32),
    RemoteFile(u32, u32),
    RemoteDevice(u32, u32),
    ApiSet(u32),
    ApiObject { key: u32, provider: u32, data: u32 },
}
#[derive(Clone, Copy, Default, serde::Serialize, serde::Deserialize)]
pub struct ThreadUpdate {
    pub suspend_count: Option<u32>,
    pub terminate: Option<u32>,
}
#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
struct ThreadControl {
    tid: u32,
    ce_priority: u8,
    suspend_count: u32,
}
pub struct ProcessSnapshotEntry {
    pub pid: u32,
    pub path: String,
    pub image_base: u32,
    pub threads: Vec<u32>,
}

#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct ToolhelpSnapshot {
    pub processes: Vec<Vec<u8>>,
    pub threads: Vec<Vec<u8>>,
    pub process_cursor: Option<usize>,
    pub thread_cursor: Option<usize>,
}

#[derive(Default)]
struct BroadcastInbox {
    windows: std::collections::BTreeSet<u32>,
    pending: std::collections::VecDeque<(u32, u32, u32, u32)>,
}

#[derive(Default)]
struct Domain {
    broadcasts: HashMap<u32, BroadcastInbox>,
    queues: crate::message_queue::Directory,
    api_gate: Arc<Mutex<()>>,
    clipboard: crate::clipboard::SharedClipboard,
    cedb_notifications: HashMap<u32, crate::cedb::notifications::ProcessNotifications>,
    next_tid: u32,
    threads: HashMap<(u32, usize), ThreadControl>,
    updates: HashMap<(u32, usize), ThreadUpdate>,
    process_kills: HashMap<u32, u32>,
    device_shutdown: bool,
    held_start: HashSet<u32>,
    first_slices: crate::first_slice::Table,
    entries: HashMap<(u32, u32), Option<HandleObject>>,
    names: HashMap<String, HandleObject>,
    next: u32,
    next_pid: u32,
    active: HashSet<u32>,
    process_images: HashMap<u32, (String, u32)>,
    // Derived from each process's separately archived image_metadata record.
    process_versions: HashMap<u32, u32>,
    toolhelp_snapshots: HashMap<(u32, u32), ToolhelpSnapshot>,
    exits: HashMap<(u32, Option<usize>), u32>,
    deferred_process_exits: HashSet<u32>,
    child_ids: HashMap<u32, u32>,
    files: HashMap<HandleObject, VfsObject>,
    mappings: HashMap<u32, std::sync::Weak<crate::file_mapping::FileMapping>>,
    mapping_names: HashMap<String, std::sync::Weak<crate::file_mapping::FileMapping>>,
    mapping_refs: HashMap<(u32, u32), Arc<crate::file_mapping::FileMapping>>,
    imports: HashMap<(u32, u32), VfsObject>,
    // Host-only invalidation for imported/closed VFS aliases; never archived.
    file_changes: u64,
}
impl Domain {
    fn take_process_exit_request(&mut self, pid: u32) -> Option<u32> {
        self.process_kills
            .remove(&pid)
            .or_else(|| self.device_shutdown.then_some(0))
    }
}
pub struct HandleTable {
    domain: Arc<Mutex<Domain>>,
    pid: u32,
    files_synced: AtomicU64,
    pub services: crate::ce_services::Context,
}
impl Clone for HandleTable {
    fn clone(&self) -> Self {
        Self::from_domain(self.domain.clone(), self.pid, self.services.clone())
    }
}
impl Default for HandleTable {
    fn default() -> Self {
        let mut domain = Domain {
            next: 0xd2000000,
            next_pid: 2,
            next_tid: 2,
            ..Domain::default()
        };
        domain.active.insert(1);
        domain.threads.insert(
            (1, 0),
            ThreadControl {
                ce_priority: 251,
                tid: 1,
                suspend_count: 0,
            },
        );
        Self::from_domain(Arc::new(Mutex::new(domain)), 1, Default::default())
    }
}
impl HandleTable {
    fn from_domain(
        domain: Arc<Mutex<Domain>>,
        pid: u32,
        services: crate::ce_services::Context,
    ) -> Self {
        Self {
            domain,
            pid,
            files_synced: AtomicU64::new(u64::MAX),
            services,
        }
    }
    /// One VFS reconciliation per namespace change, not per WinCE call.
    /// The domain mutex publishes the actual resources; this atomic is only a
    /// host polling hint. Every clone/restore starts with a full reconciliation.
    pub(crate) fn poll_file_changes(&self) -> bool {
        let epoch = self.domain.lock().unwrap().file_changes;
        self.files_synced.swap(epoch, Ordering::Relaxed) != epoch
    }
    pub fn with_clipboard<T>(
        &self,
        apply: impl FnOnce(&mut crate::clipboard::SharedClipboard, u32) -> T,
    ) -> Result<T, crate::KernelError> {
        let mut domain = self
            .domain
            .lock()
            .map_err(|_| crate::KernelError::SharedState("clipboard domain poisoned"))?;
        Ok(apply(&mut domain.clipboard, self.pid))
    }
    pub fn capture_clipboard(&self) -> Result<crate::clipboard::SharedSnapshot, String> {
        let domain = self
            .domain
            .lock()
            .map_err(|_| "clipboard domain poisoned")?;
        Ok(domain.clipboard.capture())
    }
    pub fn restore_clipboard(&self, saved: crate::clipboard::SharedSnapshot) -> Result<(), String> {
        let mut domain = self
            .domain
            .lock()
            .map_err(|_| "clipboard domain poisoned")?;
        let clipboard = saved.restore(
            |pid, thread| {
                domain.active.contains(&pid)
                    && domain.threads.contains_key(&(pid, thread))
                    && !domain.exits.contains_key(&(pid, Some(thread)))
            },
            |pid| domain.active.contains(&pid),
        )?;
        domain.clipboard = clipboard;
        Ok(())
    }
    pub fn process_id(&self) -> u32 {
        self.pid
    }

    pub(crate) fn with_queues<T>(
        &self,
        apply: impl FnOnce(&mut crate::message_queue::Directory, u32) -> T,
    ) -> T {
        let mut domain = self.domain.lock().unwrap_or_else(|e| e.into_inner());
        apply(&mut domain.queues, self.pid)
    }

    pub(crate) fn relink_queues(&self, queues: &mut HashMap<u32, crate::MsgQueue>) {
        self.with_queues(|directory, pid| directory.relink(pid, queues));
    }

    pub(crate) fn set_broadcast_window(&self, hwnd: u32, eligible: bool) {
        let mut d = self.domain.lock().unwrap_or_else(|e| e.into_inner());
        if eligible && d.active.contains(&self.pid) {
            d.broadcasts
                .entry(self.pid)
                .or_default()
                .windows
                .insert(hwnd);
        } else if let Some(inbox) = d.broadcasts.get_mut(&self.pid) {
            inbox.windows.remove(&hwnd);
            inbox.pending.retain(|m| m.0 != hwnd);
        }
    }

    /// Snapshot recipients under the device lock. Only registered messages
    /// cross processes here. Their two DWORDs are opaque to the kernel.
    pub fn post_registered_broadcast(&self, msg: u32, wp: u32, lp: u32) -> bool {
        if !(0xc000..=0xffff).contains(&msg) {
            return false;
        }
        let Ok(mut d) = self.domain.lock() else {
            return false;
        };
        if d.broadcasts.iter().any(|(&pid, inbox)| {
            pid != self.pid && inbox.windows.len() > 256usize.saturating_sub(inbox.pending.len())
        }) {
            return false;
        }
        for (&pid, inbox) in &mut d.broadcasts {
            if pid != self.pid {
                inbox
                    .pending
                    .extend(inbox.windows.iter().map(|&hwnd| (hwnd, msg, wp, lp)));
            }
        }
        true
    }

    pub fn pump_broadcasts(
        &self,
        queue: &mut std::collections::VecDeque<(u32, u32, u32, u32)>,
    ) -> bool {
        let mut d = self.domain.lock().unwrap_or_else(|e| e.into_inner());
        let Some(inbox) = d.broadcasts.get_mut(&self.pid) else {
            return true;
        };
        let n = inbox
            .pending
            .len()
            .min(256usize.saturating_sub(queue.len()));
        queue.extend(inbox.pending.drain(..n));
        inbox.pending.is_empty()
    }

    pub fn broadcast_ready(&self, threads: &HashMap<u32, usize>, owner: usize) -> bool {
        let d = self.domain.lock().unwrap_or_else(|e| e.into_inner());
        d.broadcasts.get(&self.pid).is_some_and(|inbox| {
            inbox
                .pending
                .iter()
                .any(|m| threads.get(&m.0).copied().unwrap_or(0) == owner)
        })
    }

    pub fn subscribe_cedb(
        &self,
        handle: u32,
        window: u32,
        volume: crate::cedb::generic::Guid,
        database: u32,
        request: Option<crate::cedb::notifications::ExtendedRequest>,
    ) {
        self.domain
            .lock()
            .unwrap()
            .cedb_notifications
            .entry(self.pid)
            .or_default()
            .subscribe(handle, window, volume, database, request);
    }

    pub fn unsubscribe_cedb(&self, handle: u32) {
        self.update_cedb_notifications(|subscriptions| subscriptions.remove(handle));
    }

    pub(crate) fn remove_cedb_window(&self, window: u32) -> Vec<u32> {
        self.update_cedb_notifications(|subscriptions| subscriptions.remove_window(window))
    }

    fn update_cedb_notifications<T: Default>(
        &self,
        update: impl FnOnce(&mut crate::cedb::notifications::ProcessNotifications) -> T,
    ) -> T {
        let mut domain = self.domain.lock().unwrap();
        if let std::collections::hash_map::Entry::Occupied(mut entry) =
            domain.cedb_notifications.entry(self.pid)
        {
            let result = update(entry.get_mut());
            if entry.get().is_empty() {
                entry.remove();
            }
            result
        } else {
            T::default()
        }
    }

    pub fn publish_cedb(
        &self,
        source: Option<u32>,
        volume: crate::cedb::generic::Guid,
        database: u32,
        object: u32,
        change: crate::cedb::notifications::Change,
    ) {
        for (&pid, subscriptions) in &mut self.domain.lock().unwrap().cedb_notifications {
            subscriptions.publish(
                source.filter(|_| pid == self.pid),
                volume,
                database,
                object,
                change,
            );
        }
    }

    pub fn drain_cedb(&self, capacity: usize) -> Vec<crate::cedb::notifications::Notification> {
        self.update_cedb_notifications(|subscriptions| subscriptions.drain(capacity))
    }

    pub fn track_cedb_allocation(&self, pointer: u32, window: u32, heap: u32) -> bool {
        self.update_cedb_notifications(|subscriptions| {
            subscriptions.record_allocation(pointer, window, heap)
        })
    }

    pub fn release_cedb_allocation(&self, pointer: u32, heap: u32) -> bool {
        self.update_cedb_notifications(|subscriptions| subscriptions.free(pointer, heap))
    }

    pub(crate) fn owns_cedb_allocation(&self, pointer: u32) -> bool {
        self.domain
            .lock()
            .unwrap()
            .cedb_notifications
            .get(&self.pid)
            .is_some_and(|subscriptions| subscriptions.owns(pointer))
    }

    pub(crate) fn capture_cedb_notifications(
        &self,
    ) -> Result<crate::cedb::notifications::ProcessNotifications, String> {
        let domain = self.domain.lock().map_err(|_| "handle domain poisoned")?;
        Ok(domain
            .cedb_notifications
            .get(&self.pid)
            .cloned()
            .unwrap_or_default())
    }

    pub(crate) fn restore_cedb_notifications(
        &self,
        saved: crate::cedb::notifications::ProcessNotifications,
    ) -> Result<(), String> {
        let mut domain = self.domain.lock().map_err(|_| "handle domain poisoned")?;
        if saved.is_empty() {
            domain.cedb_notifications.remove(&self.pid);
        } else {
            domain.cedb_notifications.insert(self.pid, saved);
        }
        Ok(())
    }
    pub fn set_process_version(&self, version: u32) -> Result<(), String> {
        let mut domain = self.domain.lock().map_err(|_| "process domain poisoned")?;
        domain.process_versions.insert(self.pid, version);
        Ok(())
    }
    pub fn process_version(&self, pid: u32) -> Result<Option<u32>, String> {
        let domain = self.domain.lock().map_err(|_| "process domain poisoned")?;
        Ok(domain
            .active
            .contains(&pid)
            .then(|| domain.process_versions.get(&pid).copied())
            .flatten())
    }
    pub fn set_process_image(&self, path: &str, image_base: u32) {
        self.domain
            .lock()
            .unwrap()
            .process_images
            .insert(self.pid, (path.to_owned(), image_base));
    }

    pub fn snapshot_processes(&self) -> Vec<ProcessSnapshotEntry> {
        let domain = self.domain.lock().unwrap();
        let mut processes = Vec::new();
        for (&pid, (path, image_base)) in &domain.process_images {
            if !domain.active.contains(&pid) || domain.held_start.contains(&pid) {
                continue;
            }
            let mut threads: Vec<_> = domain
                .threads
                .iter()
                .filter(|&(&(owner, index), _)| {
                    owner == pid && !domain.exits.contains_key(&(pid, Some(index)))
                })
                .map(|(_, thread)| thread.tid)
                .collect();
            threads.sort_unstable();
            processes.push(ProcessSnapshotEntry {
                pid,
                path: path.clone(),
                image_base: *image_base,
                threads,
            });
        }
        processes.sort_unstable_by_key(|process| process.pid);
        processes
    }

    pub fn add_toolhelp_snapshot(&self, snapshot: ToolhelpSnapshot) -> Option<u32> {
        let mut domain = self.domain.lock().unwrap();
        if domain
            .toolhelp_snapshots
            .keys()
            .filter(|&&(pid, _)| pid == self.pid)
            .count()
            >= 256
        {
            return None;
        }
        let handle = domain.next;
        domain.next = handle.checked_add(1)?;
        domain
            .toolhelp_snapshots
            .insert((self.pid, handle), snapshot);
        Some(handle)
    }

    pub fn with_toolhelp_snapshot<T>(
        &self,
        handle: u32,
        f: impl FnOnce(&mut ToolhelpSnapshot) -> T,
    ) -> Option<T> {
        self.domain
            .lock()
            .unwrap()
            .toolhelp_snapshots
            .get_mut(&(self.pid, handle))
            .map(f)
    }

    pub fn close_toolhelp_snapshot(&self, handle: u32) -> bool {
        self.domain
            .lock()
            .unwrap()
            .toolhelp_snapshots
            .remove(&(self.pid, handle))
            .is_some()
    }

    pub fn execution_gate(&self) -> Arc<Mutex<()>> {
        self.domain.lock().unwrap().api_gate.clone()
    }
    pub fn allocate_thread_id(&self) -> Option<u32> {
        let mut d = self.domain.lock().unwrap();
        let tid = d.next_tid;
        d.next_tid = tid.checked_add(1)?;
        Some(tid)
    }
    pub fn register_thread(&self, index: usize, count: u32, tid: u32) {
        self.domain
            .lock()
            .unwrap()
            .threads
            .entry((self.pid, index))
            .or_insert(ThreadControl {
                ce_priority: 251,
                tid,
                suspend_count: count,
            });
    }
    pub fn ce_thread_priority(&self, pid: u32, index: usize, priority: Option<u8>) -> Option<u8> {
        let mut domain = self.domain.lock().unwrap();
        if !domain.active.contains(&pid) || domain.exits.contains_key(&(pid, Some(index))) {
            return None;
        }
        let thread = domain.threads.get_mut(&(pid, index))?;
        if let Some(priority) = priority {
            thread.ce_priority = priority;
        }
        Some(thread.ce_priority)
    }

    pub fn thread_by_id(&self, tid: u32) -> Option<(u32, usize)> {
        let domain = self.domain.lock().unwrap();
        domain.threads.iter().find_map(|(&(pid, index), thread)| {
            (thread.tid == tid
                && domain.active.contains(&pid)
                && !domain.exits.contains_key(&(pid, Some(index)))
                && !domain.exits.contains_key(&(pid, None)))
            .then_some((pid, index))
        })
    }
    pub fn thread_id(&self, index: usize) -> Option<u32> {
        self.domain
            .lock()
            .unwrap()
            .threads
            .get(&(self.pid, index))
            .map(|t| t.tid)
    }
    pub fn set_thread_count(&self, index: usize, count: u32) {
        if let Some(t) = self
            .domain
            .lock()
            .unwrap()
            .threads
            .get_mut(&(self.pid, index))
        {
            t.suspend_count = count;
        }
    }
    pub fn change_remote_suspend(&self, pid: u32, index: usize, suspend: bool) -> Result<u32, u32> {
        let mut d = self.domain.lock().unwrap();
        if !d.active.contains(&pid) || d.exits.contains_key(&(pid, Some(index))) {
            return Err(6);
        }
        let t = d.threads.get_mut(&(pid, index)).ok_or(6u32)?;
        let previous = t.suspend_count;
        if suspend && previous == 127 {
            return Err(156);
        }
        t.suspend_count = if suspend {
            previous + 1
        } else {
            previous.saturating_sub(1)
        };
        let count = t.suspend_count;
        d.updates.entry((pid, index)).or_default().suspend_count = Some(count);
        Ok(previous)
    }
    pub fn terminate_remote_thread(&self, pid: u32, index: usize, code: u32) -> bool {
        let mut d = self.domain.lock().unwrap();
        if !d.active.contains(&pid) || !d.threads.contains_key(&(pid, index)) {
            return false;
        }
        if !d.exits.contains_key(&(pid, Some(index))) {
            d.updates
                .entry((pid, index))
                .or_default()
                .terminate
                .get_or_insert(code);
        }
        true
    }
    pub fn terminate_remote_process(&self, pid: u32, code: u32) -> bool {
        let mut d = self.domain.lock().unwrap();
        if !d.active.contains(&pid) {
            return false;
        }
        d.process_kills.entry(pid).or_insert(code);
        true
    }
    pub fn take_process_termination(&self) -> Option<u32> {
        self.domain
            .lock()
            .unwrap()
            .take_process_exit_request(self.pid)
    }
    pub(crate) fn request_device_shutdown(&self) {
        self.domain.lock().unwrap().device_shutdown = true;
    }
    pub(crate) fn device_shutdown_requested(&self) -> bool {
        self.domain.lock().unwrap().device_shutdown
    }
    pub fn take_controls(&self) -> (Option<u32>, Vec<(usize, ThreadUpdate)>) {
        let mut d = self.domain.lock().unwrap();
        let code = d.take_process_exit_request(self.pid);
        let keys: Vec<_> = d
            .updates
            .keys()
            .filter(|(pid, _)| *pid == self.pid)
            .copied()
            .collect();
        let updates = keys
            .into_iter()
            .map(|key| (key.1, d.updates.remove(&key).unwrap()))
            .collect();
        (code, updates)
    }
    pub fn hold_start(&self) {
        self.domain.lock().unwrap().held_start.insert(self.pid);
    }
    pub fn allow_start(&self) {
        self.domain.lock().unwrap().held_start.remove(&self.pid);
    }
    pub(crate) fn with_first_slices<T>(
        &self,
        f: impl FnOnce(&mut crate::first_slice::Table) -> T,
    ) -> T {
        f(&mut self.domain.lock().unwrap().first_slices)
    }
    pub fn start_allowed(&self) -> bool {
        !self.domain.lock().unwrap().held_start.contains(&self.pid)
    }

    fn canonical(&self, object: HandleObject, domain: &Domain) -> HandleObject {
        match object {
            HandleObject::Thread(index) => HandleObject::RemoteThread(self.pid, index),
            HandleObject::CurrentProcess => HandleObject::RemoteProcess(self.pid),
            HandleObject::ChildProcess(key) => domain
                .child_ids
                .get(&key)
                .map_or(object, |&pid| HandleObject::RemoteProcess(pid)),
            HandleObject::ChildThread(key) => domain
                .child_ids
                .get(&key)
                .map_or(object, |&pid| HandleObject::RemoteThread(pid, 0)),
            HandleObject::File(key) => HandleObject::RemoteFile(self.pid, key),
            HandleObject::Device(key) => HandleObject::RemoteDevice(self.pid, key),
            _ => object,
        }
    }
    fn local(&self, object: HandleObject) -> HandleObject {
        match object {
            HandleObject::RemoteThread(pid, index) if pid == self.pid => {
                HandleObject::Thread(index)
            }
            HandleObject::RemoteProcess(pid) if pid == self.pid => HandleObject::CurrentProcess,
            HandleObject::RemoteFile(pid, key) if pid == self.pid => HandleObject::File(key),
            HandleObject::RemoteDevice(pid, key) if pid == self.pid => HandleObject::Device(key),
            _ => object,
        }
    }
    pub fn named(&self, name: &str) -> Option<HandleObject> {
        self.domain
            .lock()
            .unwrap()
            .names
            .get(name)
            .copied()
            .map(|o| self.local(o))
    }
    pub fn name(&mut self, name: String, object: HandleObject) {
        let mut d = self.domain.lock().unwrap();
        let object = self.canonical(object, &d);
        d.names.insert(name, object);
    }
    pub fn get(&self, handle: u32) -> Option<HandleObject> {
        self.get_in(self.pid, handle)
    }
    pub fn get_in(&self, pid: u32, handle: u32) -> Option<HandleObject> {
        self.domain
            .lock()
            .unwrap()
            .entries
            .get(&(pid, handle))
            .copied()
            .flatten()
            .map(|o| self.local(o))
    }
    pub fn contains(&self, handle: u32) -> bool {
        self.domain
            .lock()
            .unwrap()
            .entries
            .contains_key(&(self.pid, handle))
    }
    pub fn known_elsewhere(&self, handle: u32) -> bool {
        self.domain
            .lock()
            .unwrap()
            .entries
            .keys()
            .any(|(p, h)| *p != self.pid && *h == handle)
    }
    pub fn is_closed(&self, handle: u32) -> bool {
        self.domain
            .lock()
            .unwrap()
            .entries
            .get(&(self.pid, handle))
            .is_some_and(|o| o.is_none())
    }
    pub fn is_empty(&self) -> bool {
        !self
            .domain
            .lock()
            .unwrap()
            .entries
            .keys()
            .any(|(p, _)| *p == self.pid)
    }
    pub fn bind(&mut self, handle: u32, object: HandleObject) {
        self.bind_in(self.pid, handle, object);
    }
    pub fn bind_in(&mut self, pid: u32, handle: u32, object: HandleObject) {
        let mut d = self.domain.lock().unwrap();
        let object = self.canonical(object, &d);
        if d.entries
            .get(&(pid, handle))
            .is_some_and(|entry| *entry != Some(object))
        {
            return;
        }
        if let HandleObject::Mapping(key) = object {
            if let Some(mapping) = d.mappings.get(&key).and_then(std::sync::Weak::upgrade) {
                d.mapping_refs.insert((pid, handle), mapping);
            }
        }
        d.entries.entry((pid, handle)).or_insert(Some(object));
    }
    pub fn reserve(&mut self) -> Option<u32> {
        let mut d = self.domain.lock().unwrap();
        loop {
            let handle = d.next;
            d.next = d.next.checked_add(1)?;
            if !d.entries.keys().any(|(_, h)| *h == handle) {
                return Some(handle);
            }
        }
    }
    /// Share the checkpointed handle sequence so a destroyed HWND can never
    /// be confused with a later window reusing its process-local HWND.
    pub(crate) fn allocate_window_alias(&mut self) -> Option<u32> {
        let offset = self.reserve()?.checked_sub(0xd200_0000)?;
        crate::taskbar::new_foreign_handle(offset)
    }
    pub fn duplicate(&mut self, object: HandleObject) -> Option<u32> {
        let handle = self.reserve()?;
        self.bind(handle, object);
        Some(handle)
    }
    pub fn close(&mut self, handle: u32) -> Option<(HandleObject, bool)> {
        self.close_in(self.pid, handle)
    }
    pub fn close_in(&mut self, pid: u32, handle: u32) -> Option<(HandleObject, bool)> {
        self.close_in_checked(pid, handle).ok().flatten()
    }
    pub fn close_checked(&mut self, handle: u32) -> Result<Option<(HandleObject, bool)>, u32> {
        self.close_in_checked(self.pid, handle)
    }
    fn close_in_checked(
        &mut self,
        pid: u32,
        handle: u32,
    ) -> Result<Option<(HandleObject, bool)>, u32> {
        let mut d = self.domain.lock().map_err(|_| 29u32)?;
        let Some(object) = d.entries.get(&(pid, handle)).copied().flatten() else {
            return Ok(None);
        };
        let last = !d
            .entries
            .iter()
            .any(|(slot, o)| *slot != (pid, handle) && *o == Some(object));
        // Metadata publication must succeed before the owned reference closes.
        if last {
            if let HandleObject::ApiSet(provider) | HandleObject::ApiObject { provider, .. } =
                object
            {
                let referenced = d.entries.iter().any(|(slot, entry)| {
                    *slot != (pid, handle)
                        && matches!(entry, Some(HandleObject::ApiSet(key) | HandleObject::ApiObject { provider: key, .. }) if *key == provider)
                });
                if !referenced {
                    self.services.with(|state| {
                        state.sets.remove(&provider);
                        Ok(())
                    })?;
                }
            }
        }
        *d.entries.get_mut(&(pid, handle)).unwrap() = None;
        d.file_changes = d.file_changes.wrapping_add(1);
        d.imports.remove(&(pid, handle));
        d.mapping_refs.remove(&(pid, handle));
        if last {
            d.names.retain(|_, o| *o != object);
            d.files.remove(&object);
        }
        Ok(Some((self.local(object), last)))
    }
    pub fn invalidate_files(&mut self) {
        let handles: Vec<_> = self
            .owned()
            .into_iter()
            .filter_map(|(h, o)| {
                matches!(o, HandleObject::File(_) | HandleObject::RemoteFile(..)).then_some(h)
            })
            .collect();
        for h in handles {
            self.close(h);
        }
    }
    pub fn owned(&self) -> Vec<(u32, HandleObject)> {
        self.domain
            .lock()
            .unwrap()
            .entries
            .iter()
            .filter_map(|(&(p, h), &o)| {
                (p == self.pid)
                    .then(|| o.map(|o| (h, self.local(o))))
                    .flatten()
            })
            .collect()
    }
    pub fn new_child(&mut self) -> Option<(u32, HandleTable)> {
        let mut d = self.domain.lock().unwrap();
        let pid = d.next_pid;
        d.next_pid = pid.checked_add(1)?;
        let handle = 0xd1000000u32.checked_add(pid.checked_mul(2)?)?;
        if handle >= 0xd2000000 {
            return None;
        }
        let tid = d.next_tid;
        d.next_tid = tid.checked_add(1)?;
        d.threads.insert(
            (pid, 0),
            ThreadControl {
                ce_priority: 251,
                tid,
                suspend_count: 0,
            },
        );
        d.active.insert(pid);
        d.child_ids.insert(handle, pid);
        Some((
            handle,
            Self::from_domain(self.domain.clone(), pid, self.services.clone()),
        ))
    }
    pub fn child(&self, handle: u32) -> Option<Self> {
        let pid = *self.domain.lock().unwrap().child_ids.get(&handle)?;
        Some(Self::from_domain(
            self.domain.clone(),
            pid,
            self.services.clone(),
        ))
    }
    pub fn child_id(&self, handle: u32) -> Option<u32> {
        self.domain.lock().unwrap().child_ids.get(&handle).copied()
    }
    pub fn focus_after_exit(&self, preferred: u32) -> u32 {
        let d = self.domain.lock().unwrap();
        if d.active.contains(&preferred) {
            preferred
        } else {
            d.active.iter().copied().min().unwrap_or(preferred)
        }
    }
    pub fn is_active(&self, pid: u32) -> bool {
        self.domain.lock().unwrap().active.contains(&pid)
    }
    fn retire_ce_services(&self, d: &mut Domain) {
        match self.services.release(self.pid) {
            Ok(removed) => {
                for e in d.entries.values_mut() {
                    if matches!(e, Some(HandleObject::ApiSet(k) | HandleObject::ApiObject { provider: k, .. })
                        if removed.contains(k))
                    {
                        *e = None;
                    }
                }
            }
            Err(e) => log::error!("CE process service cleanup failed: {e}"),
        }
    }
    pub fn set_exit(&self, thread: Option<usize>, code: u32) {
        let mut d = self.domain.lock().unwrap();
        d.exits.insert((self.pid, thread), code);
        if thread.is_none() {
            self.retire_ce_services(&mut d);
        }
    }
    pub fn exit_code(&self, pid: u32, thread: Option<usize>) -> Option<u32> {
        let d = self.domain.lock().unwrap();
        if thread.is_none() && d.deferred_process_exits.contains(&pid) {
            return None;
        }
        d.exits.get(&(pid, thread)).copied()
    }
    /// A host-run child must not wake process waiters before its CPU image and
    /// heap have been dropped. Thread exit remains independently observable.
    pub fn defer_process_exit(&self) {
        self.domain
            .lock()
            .unwrap()
            .deferred_process_exits
            .insert(self.pid);
    }
    /// Called by the host after dropping the child's emulator and private RAM.
    pub fn complete_process_exit(&self, code: u32) {
        let mut d = self.domain.lock().unwrap();
        d.exits.insert((self.pid, None), code);
        d.deferred_process_exits.remove(&self.pid);
    }
    pub fn mark_inactive(&self) {
        let mut d = self.domain.lock().unwrap();
        self.retire_ce_services(&mut d);
        d.clipboard.release(self.pid, None);
        d.broadcasts.remove(&self.pid);
        d.cedb_notifications.remove(&self.pid);
        d.active.remove(&self.pid);
        d.process_images.remove(&self.pid);
        d.process_versions.remove(&self.pid);
        d.toolhelp_snapshots.retain(|&(pid, _), _| pid != self.pid);
        d.held_start.remove(&self.pid);
        d.first_slices.remove(&self.pid);
        d.process_kills.remove(&self.pid);
        d.updates.retain(|(pid, _), _| *pid != self.pid);
    }
    pub fn export_file(&self, object: HandleObject, file: VfsObject) {
        let mut d = self.domain.lock().unwrap();
        let object = self.canonical(object, &d);
        d.files.entry(object).or_insert(file);
    }
    pub fn file(&self, object: HandleObject) -> Option<VfsObject> {
        let d = self.domain.lock().unwrap();
        d.files.get(&self.canonical(object, &d)).cloned()
    }
    pub fn queue_file(&self, pid: u32, handle: u32, file: VfsObject) {
        let mut domain = self.domain.lock().unwrap();
        domain.imports.insert((pid, handle), file);
        domain.file_changes = domain.file_changes.wrapping_add(1);
    }
    pub(crate) fn snapshot_mapping_bindings(
        &self,
        coordinated: bool,
    ) -> Result<
        (
            Vec<(u32, Arc<crate::file_mapping::FileMapping>)>,
            Vec<(String, u32)>,
        ),
        String,
    > {
        let domain = self.domain.lock().map_err(|_| "handle domain poisoned")?;
        if !coordinated && domain.active.len() != 1 && !domain.mappings.is_empty() {
            return Err("cannot capture mappings shared across processes".into());
        }
        let bindings = domain
            .mapping_refs
            .iter()
            .filter(|((owner, _), _)| *owner == self.pid)
            .map(|((_, handle), mapping)| (*handle, mapping.clone()))
            .collect();
        let names = domain
            .mapping_names
            .iter()
            .filter_map(|(name, mapping)| {
                mapping
                    .upgrade()
                    .filter(|mapping| {
                        !coordinated
                            || domain.mapping_refs.iter().any(|(&(owner, _), object)| {
                                owner == self.pid && object.key == mapping.key
                            })
                    })
                    .map(|mapping| (name.clone(), mapping.key))
            })
            .collect();
        Ok((bindings, names))
    }

    pub(crate) fn restore_mapping_bindings(
        &mut self,
        mappings: &HashMap<u32, Arc<crate::file_mapping::FileMapping>>,
        handles: &[(u32, u32)],
        names: Vec<(String, u32)>,
    ) -> Result<(), String> {
        let mut domain = self.domain.lock().map_err(|_| "handle domain poisoned")?;
        let mut refs = HashMap::new();
        for &(handle, key) in handles {
            let slot = (self.pid, handle);
            if domain.entries.get(&slot) != Some(&Some(HandleObject::Mapping(key))) {
                return Err("invalid saved section handle".into());
            }
            let mapping = mappings.get(&key).ok_or("missing saved section backing")?;
            if refs.insert(slot, mapping.clone()).is_some() {
                return Err("duplicate saved section handle".into());
            }
        }
        if domain.entries.iter().any(|(slot, object)| {
            matches!(object, Some(HandleObject::Mapping(_))) && !refs.contains_key(slot)
        }) {
            return Err("missing saved section handle".into());
        }
        for (name, key) in names {
            let mapping = mappings.get(&key).ok_or("missing named section backing")?;
            if domain
                .mapping_names
                .insert(name, Arc::downgrade(mapping))
                .is_some()
            {
                return Err("duplicate saved section name".into());
            }
        }
        domain.mappings = mappings
            .iter()
            .map(|(&key, mapping)| (key, Arc::downgrade(mapping)))
            .collect();
        domain.mapping_refs = refs;
        Ok(())
    }

    pub fn named_mapping(&self, name: &str) -> Option<Arc<crate::file_mapping::FileMapping>> {
        self.domain
            .lock()
            .unwrap()
            .mapping_names
            .get(name)?
            .upgrade()
    }
    pub fn mapping(&self, handle: u32) -> Option<Arc<crate::file_mapping::FileMapping>> {
        self.domain
            .lock()
            .unwrap()
            .mapping_refs
            .get(&(self.pid, handle))
            .cloned()
    }
    pub fn insert_mapping(
        &mut self,
        handle: u32,
        name: Option<String>,
        object: Arc<crate::file_mapping::FileMapping>,
    ) {
        let mut d = self.domain.lock().unwrap();
        d.mappings.retain(|_, m| m.strong_count() != 0);
        d.mapping_names.retain(|_, m| m.strong_count() != 0);
        if let Some(name) = name {
            d.mapping_names.insert(name, Arc::downgrade(&object));
        }
        d.mappings.insert(object.key, Arc::downgrade(&object));
        d.entries
            .insert((self.pid, handle), Some(HandleObject::Mapping(object.key)));
        d.mapping_refs.insert((self.pid, handle), object);
    }
    pub fn take_files(&self) -> Vec<(u32, VfsObject)> {
        let mut d = self.domain.lock().unwrap();
        let keys: Vec<_> = d
            .imports
            .keys()
            .filter(|(p, _)| *p == self.pid)
            .copied()
            .collect();
        keys.into_iter()
            .map(|key| (key.1, d.imports.remove(&key).unwrap()))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn process_wait_stays_pending_until_host_releases_child_ram() {
        use crate::{memory_division::MemoryDivision, Heap};
        let mut parent = HandleTable::default();
        let (_, child) = parent.new_child().unwrap();
        let pid = child.process_id();
        let ram = MemoryDivision::new(32 * 4096, 16).unwrap();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        child.defer_process_exit();
        let budget = ram.clone();
        let worker = std::thread::spawn(move || {
            let mut heap = Heap::new(0x100000, 0x40000);
            assert!(heap.attach_ram(Some(budget)));
            heap.alloc(4 * 4096 - 8).unwrap();
            child.set_exit(Some(0), 74);
            child.set_exit(None, 74);
            child.mark_inactive();
            ready_tx.send(()).unwrap();
            // Force the race window: guest exit has happened but host cleanup
            // has deliberately not refunded the child's four pages yet.
            release_rx.recv().unwrap();
            drop(heap);
            child.complete_process_exit(74);
        });
        ready_rx.recv().unwrap();
        assert_eq!(ram.snapshot().program_used, 4);
        assert_eq!(parent.exit_code(pid, Some(0)), Some(74));
        assert_eq!(parent.exit_code(pid, None), None);
        release_tx.send(()).unwrap();
        worker.join().unwrap();
        assert_eq!(parent.exit_code(pid, None), Some(74));
        assert_eq!(ram.snapshot().program_used, 0);
    }
    #[test]
    fn handles_share_identity_until_the_last_reference_closes() {
        let mut table = HandleTable::default();
        let object = HandleObject::Event(0xdeade001);
        table.bind(0xdeade001, object);
        let alias = table.duplicate(object).unwrap();
        assert!(!(0xd1000000..0xd2000000).contains(&alias));
        assert_eq!(table.close(0xdeade001), Some((object, false)));
        assert_eq!(table.get(alias), Some(object));
        assert_eq!(table.close(alias), Some((object, true)));
        assert_eq!(table.close(alias), None);
        assert!(table.is_closed(alias));
    }
    #[test]
    fn cross_process_namespaces_share_identity_and_last_reference() {
        let mut parent = HandleTable::default();
        let (_, mut child) = parent.new_child().unwrap();
        parent.bind(11, HandleObject::Thread(0));
        let object = child.get_in(parent.process_id(), 11).unwrap();
        assert_eq!(object, HandleObject::RemoteThread(parent.process_id(), 0));
        child.bind(12, object);
        assert_eq!(parent.get(12), None);
        assert_eq!(parent.close(11), Some((HandleObject::Thread(0), false)));
        parent.set_exit(Some(0), 7);
        assert_eq!(child.exit_code(parent.process_id(), Some(0)), Some(7));
        assert_eq!(child.close(12), Some((object, true)));
    }
    #[test]
    fn process_primary_and_worker_ids_are_unique_in_the_shared_domain() {
        let mut root = HandleTable::default();
        let first = root.allocate_thread_id().unwrap();
        root.register_thread(1, 0, first);
        let (_, child) = root.new_child().unwrap();
        let worker = child.allocate_thread_id().unwrap();
        child.register_thread(1, 1, worker);
        assert_eq!(root.thread_id(0), Some(1));
        let ids = [1, first, child.thread_id(0).unwrap(), worker];
        assert_eq!(ids.into_iter().collect::<HashSet<_>>().len(), 4);
    }
    #[test]
    fn remote_suspend_counts_limit_and_termination_are_owned_requests() {
        let mut root = HandleTable::default();
        let (_, child) = root.new_child().unwrap();
        let pid = child.process_id();
        for count in 0..127 {
            assert_eq!(root.change_remote_suspend(pid, 0, true), Ok(count));
        }
        assert_eq!(root.change_remote_suspend(pid, 0, true), Err(156));
        assert_eq!(root.change_remote_suspend(pid, 0, false), Ok(127));
        assert!(root.terminate_remote_thread(pid, 0, 33));
        let (kill, updates) = child.take_controls();
        assert_eq!(kill, None);
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].1.suspend_count, Some(126));
        assert_eq!(updates[0].1.terminate, Some(33));
        child.set_exit(Some(0), 33);
        assert_eq!(root.change_remote_suspend(pid, 0, false), Err(6));
        assert!(root.terminate_remote_process(pid, 77));
        assert_eq!(child.take_controls().0, Some(77));
        child.mark_inactive();
        assert!(!root.terminate_remote_process(pid, 99));
    }
    #[test]
    fn late_device_backing_restore_invalidates_observed_namespace_clones() {
        let source = HandleTable::default();
        let saved = source.capture_device_handles().unwrap();
        let metadata = saved.restore_namespace().unwrap();
        assert!(metadata.poll_file_changes());
        assert!(!metadata.poll_file_changes());
        let other = metadata.clone();
        assert!(other.poll_file_changes());
        assert!(!other.poll_file_changes());
        saved
            .bind_backings(
                &metadata,
                &crate::vfs::SnapshotRestoreDomain::default(),
                &HashMap::new(),
            )
            .unwrap();
        assert!(metadata.poll_file_changes());
        assert!(other.poll_file_changes());
        assert!(!metadata.poll_file_changes());
        assert!(!other.poll_file_changes());
    }
}

#[cfg(test)]
mod clipboard_failure_tests {
    use super::*;
    #[test]
    fn poisoned_clipboard_domain_is_a_typed_error_instead_of_recovered_state() {
        let table = HandleTable::default();
        let domain = table.domain.clone();
        assert!(std::thread::spawn(move || {
            let _guard = domain.lock().unwrap();
            panic!("injected shared-owner failure");
        })
        .join()
        .is_err());
        assert!(matches!(
            table.with_clipboard(|_, _| ()),
            Err(crate::KernelError::SharedState(_))
        ));
        assert!(table.capture_clipboard().is_err());
        assert!(table.process_version(table.process_id()).is_err());
        assert!(table.set_process_version(0x0006_0000).is_err());
    }
}
