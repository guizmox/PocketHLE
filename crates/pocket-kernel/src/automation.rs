//! Immutable type metadata, interface references and descriptor allocation owners.
use pocket_pe::typelib::Library;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};
pub const MAX_OBJECTS: usize = 4096;
/// Allocation backing an Automation array.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct ArrayVector {
    pub vartype: u16,
    pub elements: u32,
    pub dimensions: u16,
}

impl ArrayVector {
    pub const HEADER_BYTES: u32 = 16;
    pub const BOUND_BYTES: u32 = 8;

    pub fn data_offset(self) -> u32 {
        Self::HEADER_BYTES + u32::from(self.dimensions) * Self::BOUND_BYTES
    }
    pub const MAX_BYTES: u32 = 16 * 1024 * 1024;

    pub fn element_size(self) -> Option<u32> {
        match self.vartype {
            16 | 17 => Some(1),     // I1, UI1
            2 | 11 | 18 => Some(2), // I2, BOOL, UI2
            3 | 4 | 8 | 10 | 19 | 22 | 23 => Some(4),
            5 | 6 | 7 | 20 | 21 => Some(8),
            12 | 14 => Some(16), // VARIANT, DECIMAL
            _ => None,
        }
    }

    pub fn allocation_size(self) -> Option<u32> {
        if self.dimensions == 0 {
            return None;
        }
        self.elements
            .checked_mul(self.element_size()?)
            .filter(|&bytes| bytes <= Self::MAX_BYTES)?
            .checked_add(self.data_offset())
    }
}

pub(crate) fn read_array_record(
    header: pocket_snapshot::fields::Header,
    input: &mut dyn std::io::Read,
) -> std::io::Result<HashMap<u32, ArrayVector>> {
    use pocket_snapshot::fields;
    match header.version {
        1 => {
            #[derive(Deserialize)]
            struct Vector {
                vartype: u16,
                elements: u32,
            }
            let old: HashMap<u32, Vector> = fields::read_value(header, input)?;
            Ok(old
                .into_iter()
                .map(|(pointer, v)| {
                    (
                        pointer,
                        ArrayVector {
                            vartype: v.vartype,
                            elements: v.elements,
                            dimensions: 1,
                        },
                    )
                })
                .collect())
        }
        2 => fields::read_value(header, input),
        version => Err(fields::version(0x0318, "automation_arrays", version)),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    Library,
    TypeInfo { parent: u32, index: usize },
}
#[derive(Debug, Clone)]
pub struct Object {
    pub vtable: u32,
    pub refs: u32,
    pub key: String,
    pub metadata: Arc<Library>,
    pub kind: Kind,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Descriptor {
    pub owner: u32,
    pub allocations: Vec<u32>,
}
#[derive(Debug, Default, Clone)]
pub struct State {
    pub arrays: HashMap<u32, ArrayVector>,
    pub parsed: HashMap<String, Arc<Library>>,
    pub raw: HashMap<String, Vec<u8>>,
    pub objects: HashMap<u32, Object>,
    pub descriptors: HashMap<u32, Descriptor>,
    /// A synchronous metadata call cannot yield; unpublished descriptors are
    /// retired by its dispatch guard on success, bad pointers and allocation errors.
    pub transient: Vec<u32>,
}
impl State {
    pub fn owns(&self, p: u32) -> bool {
        self.arrays.contains_key(&p)
            || self.objects.contains_key(&p)
            || self
                .descriptors
                .values()
                .any(|d| d.allocations.contains(&p))
            || self.transient.contains(&p)
    }
    pub(crate) fn capture(&self, heap: &crate::HeapSnapshot) -> Result<Snapshot, String> {
        if !self.transient.is_empty() {
            return Err("Automation allocation transaction active".into());
        }
        let mut raw = HashMap::new();
        let mut objects = HashMap::new();
        for (&p, o) in &self.objects {
            raw.entry(o.key.clone()).or_insert(
                self.raw
                    .get(&o.key)
                    .ok_or("Automation metadata source missing")?
                    .clone(),
            );
            objects.insert(
                p,
                SavedObject {
                    refs: o.refs,
                    key: o.key.clone(),
                    kind: o.kind,
                },
            );
        }
        let saved = Snapshot {
            raw,
            objects,
            descriptors: self.descriptors.clone(),
        };
        saved.validate(heap, |_| false)?;
        Ok(saved)
    }
}
#[derive(Serialize, Deserialize)]
struct SavedObject {
    refs: u32,
    key: String,
    kind: Kind,
}
#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Snapshot {
    raw: HashMap<String, Vec<u8>>,
    objects: HashMap<u32, SavedObject>,
    descriptors: HashMap<u32, Descriptor>,
}
impl Snapshot {
    pub(crate) fn validate(
        &self,
        heap: &crate::HeapSnapshot,
        other: impl Fn(u32) -> bool,
    ) -> Result<(), String> {
        let bad = || "invalid Automation metadata or allocation owner".to_string();
        if self.objects.len() > MAX_OBJECTS
            || self.raw.len() > MAX_OBJECTS
            || self.descriptors.len() > MAX_OBJECTS
            || self.raw.values().map(Vec::len).sum::<usize>() > 64 * 1024 * 1024
        {
            return Err(bad());
        }
        let parsed = self
            .raw
            .iter()
            .map(|(k, b)| Ok((k, pocket_pe::typelib::parse(b).map_err(|_| bad())?)))
            .collect::<Result<HashMap<_, _>, String>>()?;
        if parsed.values().map(metadata_bytes).sum::<usize>() > 128 * 1024 * 1024 {
            return Err(bad());
        }
        let mut allocations = HashSet::new();
        for (&p, o) in &self.objects {
            let lib = parsed.get(&o.key).ok_or_else(bad)?;
            let size = match o.kind {
                Kind::Library => 56,
                Kind::TypeInfo { parent, index } => {
                    let owner = self.objects.get(&parent).ok_or_else(bad)?;
                    if parent == p
                        || owner.kind != Kind::Library
                        || owner.key != o.key
                        || index >= lib.types.len()
                    {
                        return Err(bad());
                    }
                    92
                }
            };
            if o.refs == 0
                || p.checked_add(size).is_none()
                || !heap.has_allocation(p, size)
                || !allocations.insert(p)
                || other(p)
            {
                return Err(bad());
            }
            if o.kind == Kind::Library
                && self
                    .objects
                    .values()
                    .filter(|c| matches!(c.kind,Kind::TypeInfo{parent,..} if parent==p))
                    .count()
                    > o.refs as usize
            {
                return Err(bad());
            }
        }
        let mut count = 0usize;
        for (&p, d) in &self.descriptors {
            count = count.checked_add(d.allocations.len()).ok_or_else(bad)?;
            if count > 262144
                || d.allocations.first() != Some(&p)
                || !self.objects.contains_key(&d.owner)
            {
                return Err(bad());
            }
            for &block in &d.allocations {
                if !heap.owns_global_block(block) || !allocations.insert(block) || other(block) {
                    return Err(bad());
                }
            }
        }
        Ok(())
    }
    pub(crate) fn restore(self) -> Result<State, String> {
        let parsed = self
            .raw
            .iter()
            .map(|(k, b)| {
                Ok((
                    k.clone(),
                    Arc::new(
                        pocket_pe::typelib::parse(b).map_err(|_| "invalid Automation source")?,
                    ),
                ))
            })
            .collect::<Result<HashMap<_, _>, String>>()?;
        let objects = self
            .objects
            .into_iter()
            .map(|(p, o)| {
                (
                    p,
                    Object {
                        vtable: p + 4,
                        refs: o.refs,
                        metadata: parsed[&o.key].clone(),
                        key: o.key,
                        kind: o.kind,
                    },
                )
            })
            .collect();
        Ok(State {
            arrays: HashMap::new(),
            parsed,
            raw: self.raw,
            objects,
            descriptors: self.descriptors,
            transient: Vec::new(),
        })
    }
}

/// Count owned metadata allocations as well as source bytes; small malicious
/// tables can alias one descriptor many times during decoding.
pub fn metadata_bytes(lib: &Library) -> usize {
    fn desc(d: &pocket_pe::typelib::TypeDesc) -> usize {
        std::mem::size_of_val(d) + d.child.as_ref().map_or(0, |c| desc(c))
    }
    std::mem::size_of_val(lib)
        + lib.name.len()
        + lib.type_offsets.len() * 4
        + lib
            .types
            .iter()
            .map(|t| {
                std::mem::size_of_val(t)
                    + t.name.len()
                    + t.implementations.len() * 8
                    + t.alias.as_ref().map_or(0, desc)
                    + t.functions
                        .iter()
                        .map(|f| {
                            std::mem::size_of_val(f)
                                + f.name.len()
                                + desc(&f.result)
                                + f.parameters
                                    .iter()
                                    .map(|p| std::mem::size_of_val(p) + p.name.len() + desc(&p.ty))
                                    .sum::<usize>()
                        })
                        .sum::<usize>()
            })
            .sum::<usize>()
}

#[cfg(test)]
mod checkpoint_tests {
    use super::*;
    fn library() -> Vec<u8> {
        let mut b = vec![0; 340];
        for (at, value) in [
            (0, 0x5446534d),
            (4, 0x10002),
            (20, 1),
            (24, 1),
            (56, u32::MAX),
            (84 + 5 * 16, 324),
            (88 + 5 * 16, 16),
        ] {
            b[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        b[324..340].fill(1);
        b
    }
    #[test]
    fn checkpoint_reparses_bounded_sources_and_validates_every_owned_allocation() {
        let raw = library();
        let lib = Arc::new(pocket_pe::typelib::parse(&raw).unwrap());
        let mut heap = crate::Heap::new(0x50000000, 0x10000);
        let p = heap.alloc(56).unwrap();
        let descriptor = heap.alloc(32).unwrap();
        let mut state = State::default();
        state.raw.insert("library".into(), raw);
        state.parsed.insert("library".into(), lib.clone());
        state.objects.insert(
            p,
            Object {
                vtable: p + 4,
                refs: 1,
                key: "library".into(),
                metadata: lib,
                kind: Kind::Library,
            },
        );
        state.descriptors.insert(
            descriptor,
            Descriptor {
                owner: p,
                allocations: vec![descriptor],
            },
        );
        let saved = state.capture(&heap.capture_snapshot()).unwrap();
        let bytes = serde_json::to_vec(&saved).unwrap();
        let saved: Snapshot = serde_json::from_slice(&bytes).unwrap();
        saved.validate(&heap.capture_snapshot(), |_| false).unwrap();
        assert!(saved
            .validate(&heap.capture_snapshot(), |block| block == descriptor)
            .is_err());
        let restored = saved.restore().unwrap();
        assert_eq!(restored.objects[&p].metadata.guid, [1; 16]);
        assert_eq!(restored.objects[&p].refs, 1);
        assert_eq!(restored.descriptors[&descriptor].allocations, [descriptor]);
        heap.free(descriptor);
        assert!(restored.capture(&heap.capture_snapshot()).is_err());
    }
}
