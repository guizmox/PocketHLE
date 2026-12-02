//! Process-owned COM bookkeeping. Native calls use the shared guest continuation
//! engine; this module owns only resources, never a second CPU/stack registry.
use crate::{Heap, HeapSnapshot};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
pub const MAX_SCOPES: usize = 128;
pub const MAX_OBJECTS: usize = 4096;
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Apartment {
    pub model: u32,
    pub count: u32,
    pub ole: u32,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Reference {
    pub object: u32,
    pub release: u32,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Scope {
    pub thread: usize,
    pub sp: u32,
    pub temporary: u32,
    pub references: Vec<Reference>,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NativeState {
    pub apartments: BTreeMap<usize, Apartment>,
    /// A COM-owned module pin lasts until process exit, independently of factories.
    pub servers: BTreeMap<String, u32>,
    /// The key is the shared guest frame allocation, not a copied continuation.
    pub scopes: BTreeMap<u32, Scope>,
}
#[derive(Debug, Clone, Default)]
pub struct State {
    pub native: NativeState,
    pub streams: Streams,
    pub bindings: Bindings,
    pub automation: crate::automation::State,
    pub errors: crate::com_error::State,
}
impl State {
    pub fn owns(&self, address: u32) -> bool {
        self.errors.owns(address)
            || self.automation.owns(address)
            || self.bindings.objects.contains_key(&address)
            || self.streams.objects.contains_key(&address)
            || self.streams.backings.values().any(|b| b.handle == address)
            || self.native.scopes.contains_key(&address)
            || self.native.scopes.values().any(|s| s.temporary == address)
    }
    pub fn retire_threads(
        &mut self,
        heap: &mut Heap,
        exports: &mut HashMap<u32, HashMap<String, u32>>,
        finished: impl Fn(usize) -> bool,
    ) {
        let mut frames = Vec::new();
        self.native.scopes.retain(|&frame, scope| {
            if !finished(scope.thread) {
                return true;
            }
            // ExitThread/TerminateThread do not unwind arbitrary native code.
            // Retire HLE storage without inventing calls into an abandoned stack.
            if heap.msize(scope.temporary).is_some() {
                heap.free(scope.temporary);
            }
            if heap.msize(frame).is_some() {
                heap.free(frame);
            }
            frames.push(frame);
            false
        });
        if !frames.is_empty() {
            for names in exports.values_mut() {
                names.retain(|_, p| !frames.contains(p));
            }
        }
        self.native.apartments.retain(|t, _| !finished(*t));
        self.errors.retire_threads(heap, finished);
    }
}
impl NativeState {
    pub fn validate(
        &self,
        heap: &HeapSnapshot,
        thread: impl Fn(usize) -> bool,
        module: impl Fn(u32) -> bool,
        root: impl Fn(u32, usize, u32) -> bool,
    ) -> Result<(), String> {
        if self.apartments.len() > 4096
            || self.servers.len() > 4096
            || self.scopes.len() > MAX_SCOPES
            || self.apartments.iter().any(|(&t, a)| {
                !thread(t) || !matches!(a.model, 0 | 2) || a.count == 0 || a.ole > a.count
            })
            || self
                .servers
                .iter()
                .any(|(path, &m)| path.is_empty() || path.len() > 65536 || !module(m))
        {
            return Err("invalid checkpoint COM apartment/module owner".into());
        }
        let mut storage = std::collections::HashSet::new();
        for (&frame, scope) in &self.scopes {
            if !thread(scope.thread)
                || !root(frame, scope.thread, scope.sp)
                || scope.sp == 0
                || !heap.has_allocation(frame, 256)
                || !heap.has_allocation_at_least(scope.temporary, 20)
                || !storage.insert(frame)
                || !storage.insert(scope.temporary)
                || (scope.references.len() > 128
                    || scope
                        .references
                        .iter()
                        .any(|r| r.object == 0 || r.release == 0))
            {
                return Err("invalid checkpoint native COM resource scope".into());
            }
        }
        Ok(())
    }
}

/// Clones retain independent cursors and one shared HGLOBAL backing.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Stream {
    pub refs: u32,
    pub backing: u64,
    pub position: u64,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Backing {
    pub handle: u32,
    pub capacity: u32,
    pub length: u32,
    pub streams: u32,
    pub delete_on_release: bool,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Streams {
    pub next_id: u64,
    pub objects: BTreeMap<u32, Stream>,
    pub backings: BTreeMap<u64, Backing>,
}
impl Streams {
    pub fn validate(&self, heap: &HeapSnapshot) -> Result<(), String> {
        if self.objects.len() > MAX_OBJECTS || self.backings.len() > MAX_OBJECTS {
            return Err("checkpoint stream quota".into());
        }
        let mut storage = std::collections::HashSet::new();
        for (&object, s) in &self.objects {
            if s.refs == 0
                || !self.backings.contains_key(&s.backing)
                || !heap.has_allocation(object, 60)
                || !storage.insert(object)
            {
                return Err("invalid checkpoint stream object".into());
            }
        }
        for (&id, b) in &self.backings {
            if id == 0
                || id > self.next_id
                || b.length > b.capacity
                || b.streams == 0
                || b.streams as usize != self.objects.values().filter(|s| s.backing == id).count()
                || !heap.has_allocation(b.handle, b.capacity)
                || !storage.insert(b.handle)
            {
                return Err("invalid checkpoint stream backing".into());
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BindContext {
    pub refs: u32,
    pub generation: u32,
    pub revision: u32,
    pub options: [u32; 8],
    pub bound: Vec<u32>,
    pub params: BTreeMap<String, u32>,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Bindings {
    pub next_id: u32,
    pub objects: BTreeMap<u32, BindContext>,
}
impl Bindings {
    pub fn validate(&self, heap: &HeapSnapshot) -> Result<(), String> {
        let mut ids = std::collections::HashSet::new();
        if self.objects.len() > MAX_OBJECTS {
            return Err("checkpoint bind context quota".into());
        }
        for (&p, b) in &self.objects {
            if !heap.has_allocation(p, 56)
                || b.refs == 0
                || b.generation == 0
                || b.generation > self.next_id
                || !ids.insert(b.generation)
                || b.bound.len() + b.params.len() > 128
                || b.options[0] != 32
                || b.bound.iter().chain(b.params.values()).any(|p| *p == 0)
                || b.params.keys().any(|k| k.len() > 65536)
            {
                return Err("invalid checkpoint bind context".into());
            }
        }
        Ok(())
    }
}

/// Check disjoint ownership before replacing any live session state. Interface
/// pointers stored in bindings are borrowed references, not heap claims.
pub fn validate_owners(
    native: &NativeState,
    streams: &Streams,
    bindings: &Bindings,
    external: impl Fn(u32) -> bool,
) -> Result<(), String> {
    let mut owners = std::collections::HashSet::new();
    let addresses = native
        .scopes
        .iter()
        .flat_map(|(&p, s)| [p, s.temporary])
        .chain(streams.objects.keys().copied())
        .chain(streams.backings.values().map(|b| b.handle))
        .chain(bindings.objects.keys().copied());
    for p in addresses {
        if !owners.insert(p) || external(p) {
            return Err("conflicting checkpoint COM storage owners".into());
        }
    }
    Ok(())
}
