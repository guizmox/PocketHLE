//! Process-local HeapCreate handles. Only the backing arena and RAM charges
//! are shared. LocalFree, CRT, clipboard and system owners see no private blocks.
use super::{Heap, HEAP_HEADER_BYTES};
use std::collections::BTreeMap;

const PREFIX: u32 = 0xd800_0000;
const LAST: u32 = 0x00ff_ffff;
const MAX_HEAPS: usize = 4096;

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub(super) struct PrivateHeaps {
    issued: u32,
    heaps: BTreeMap<u32, PrivateHeap>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct PrivateHeap {
    maximum: u32,
    used: u32,
    blocks: BTreeMap<u32, u32>,
}

impl PrivateHeap {
    fn resized_usage(&self, old: Option<u32>, size: u32) -> Option<u32> {
        let used = self
            .used
            .checked_sub(old.map_or(0, |n| n.max(1)))?
            .checked_add(size.max(1))?;
        (self.maximum == 0 || used <= self.maximum).then_some(used)
    }
}

impl PrivateHeaps {
    pub(super) fn allocations(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        self.heaps
            .values()
            .flat_map(|heap| heap.blocks.iter().map(|(&p, &n)| (p, n)))
    }

    pub(super) fn valid(&self) -> bool {
        self.issued <= LAST
            && self.heaps.len() <= MAX_HEAPS
            && self.heaps.iter().all(|(&id, heap)| {
                (PREFIX + 1..=PREFIX + self.issued).contains(&id)
                    && (heap.maximum == 0 || heap.used <= heap.maximum)
                    && heap
                        .blocks
                        .values()
                        .try_fold(0u32, |sum, &n| sum.checked_add(n.max(1)))
                        == Some(heap.used)
            })
    }
}

impl Heap {
    /// Capacity is committed on demand. A zero maximum denotes a growable heap.
    pub fn create_private_heap(&mut self, initial: u32, maximum: u32) -> Option<u32> {
        let available = self.free_bytes();
        let table = &mut self.private;
        if (maximum != 0 && initial > maximum)
            || initial > available
            || table.heaps.len() >= MAX_HEAPS
            || table.issued >= LAST
        {
            return None;
        }
        // Never recycle a stale handle, including after a checkpoint.
        table.issued += 1;
        let handle = PREFIX + table.issued;
        table.heaps.insert(
            handle,
            PrivateHeap {
                maximum,
                used: 0,
                blocks: BTreeMap::new(),
            },
        );
        Some(handle)
    }

    pub fn has_private_heap(&self, handle: u32) -> bool {
        self.private.heaps.contains_key(&handle)
    }

    pub fn private_size(&self, handle: u32, p: u32) -> Option<u32> {
        self.private.heaps.get(&handle)?.blocks.get(&p).copied()
    }

    /// Initialize before publishing. Failed copies release only the provisional
    /// chunk, even when the final size would fill the entire quota.
    pub fn resize_private<E>(
        &mut self,
        handle: u32,
        old: Option<u32>,
        size: u32,
        in_place: bool,
        initialize: impl FnOnce(u32, u32) -> Result<(), E>,
    ) -> Result<Option<u32>, E> {
        let Some(heap) = self.private.heaps.get(&handle) else {
            return Ok(None);
        };
        let previous = match old {
            Some(p) => match heap.blocks.get(&p) {
                Some(&n) => Some(n),
                None => return Ok(None),
            },
            None => None,
        };
        let Some(used) = heap.resized_usage(previous, size) else {
            return Ok(None);
        };
        let Some(p) = self.resize_chunk(old.zip(previous), size, in_place, initialize)? else {
            return Ok(None);
        };
        let heap = self.private.heaps.get_mut(&handle).unwrap();
        heap.used = used;
        if let Some(old) = old {
            heap.blocks.remove(&old);
        }
        heap.blocks.insert(p, size);
        if let (Some(old), Some(n)) = (old.filter(|&old| old != p), previous) {
            self.release_chunk(old, n);
        }
        Ok(Some(p))
    }

    /// Keep the address and original allocation kind. Publish the new size
    /// only after the guest tail has been initialized successfully.
    pub fn resize_process_in_place<E>(
        &mut self,
        p: u32,
        size: u32,
        initialize: impl FnOnce(u32, u32) -> Result<(), E>,
    ) -> Result<Option<u32>, E> {
        let Some(old) = self.msize(p) else {
            return Ok(None);
        };
        if self
            .resize_chunk(Some((p, old)), size, true, initialize)?
            .is_none()
        {
            return Ok(None);
        }
        self.live.get_mut(&p).expect("live allocation").size = size;
        Ok(Some(p))
    }

    // Shared by both heap kinds. Ownership tables and private quotas are
    // committed by the caller. A failed initialization rolls back page charges.
    fn resize_chunk<E>(
        &mut self,
        previous: Option<(u32, u32)>,
        size: u32,
        in_place: bool,
        initialize: impl FnOnce(u32, u32) -> Result<(), E>,
    ) -> Result<Option<u32>, E> {
        let Some(need) = Self::chunk_size(size) else {
            return Ok(None);
        };
        if let Some((original, n)) = previous {
            let start = original - HEAP_HEADER_BYTES;
            let end = start + Self::chunk_size(n).expect("live allocation");
            if let Some(next) = start.checked_add(need) {
                if next <= end || self.extend_chunk(end, next) {
                    if let Err(e) = initialize(original, n) {
                        if next > end {
                            self.trim_chunk(end, next);
                        }
                        return Err(e);
                    }
                    if next < end {
                        self.trim_chunk(next, end);
                    }
                    return Ok(Some(original));
                }
            }
            if in_place {
                return Ok(None);
            }
        }
        let Some(p) = self.reserve_chunk(size) else {
            return Ok(None);
        };
        if let Err(e) = initialize(p, previous.map_or(0, |(_, n)| n)) {
            self.release_chunk(p, size);
            return Err(e);
        }
        Ok(Some(p))
    }

    // Extending a live allocation must not charge its last page twice.
    fn extend_chunk(&mut self, end: u32, next: u32) -> bool {
        let Ok(i) = self.free.binary_search_by_key(&end, |&(base, _)| base) else {
            return false;
        };
        let delta = next - end;
        if self.free[i].1 < delta {
            return false;
        }
        let first = end.checked_next_multiple_of(4096).unwrap_or(next);
        if first < next && !self.retain_pages(first, next - first) {
            return false;
        }
        if self.free[i].1 == delta {
            self.free.remove(i);
        } else {
            self.free[i].0 = next;
            self.free[i].1 -= delta;
        }
        true
    }

    fn trim_chunk(&mut self, end: u32, next: u32) {
        let first = end.checked_next_multiple_of(4096).unwrap_or(next);
        if first < next {
            self.release_pages(first, next - first);
        }
        self.return_extent(end, next - end);
    }

    pub fn free_private(&mut self, handle: u32, p: u32) -> bool {
        let Some(heap) = self.private.heaps.get_mut(&handle) else {
            return false;
        };
        let Some(n) = heap.blocks.remove(&p) else {
            return false;
        };
        heap.used -= n.max(1);
        self.release_chunk(p, n);
        true
    }

    pub fn destroy_private_heap(&mut self, handle: u32) -> bool {
        let Some(heap) = self.private.heaps.remove(&handle) else {
            return false;
        };
        for (p, n) in heap.blocks {
            self.release_chunk(p, n);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn alloc(h: &mut Heap, id: u32, size: u32) -> Option<u32> {
        h.resize_private(id, None, size, false, |_, _| Ok::<_, ()>(()))
            .unwrap()
    }

    #[test]
    fn process_in_place_failure_restores_extent_and_owner() {
        let mut h = Heap::new(0x10000, 0x10000);
        let p = h.alloc_cpp(16).unwrap();
        let free = h.free_bytes();
        assert_eq!(h.resize_process_in_place(p, 8192, |_, _| Err(42)), Err(42));
        assert_eq!(h.msize(p), Some(16));
        assert_eq!(h.free_bytes(), free);
        assert_eq!(
            h.resize_process_in_place(p, u32::MAX, |_, _| Ok::<_, ()>(())),
            Ok(None)
        );
        assert_eq!(
            h.resize_process_in_place(p, 8, |_, _| Ok::<_, ()>(())),
            Ok(Some(p))
        );
        assert!(!h.owns_global_block(p));
        assert_eq!(h.msize(p), Some(8));
    }

    #[test]
    fn private_heap_isolation_quotas_and_teardown() {
        let mut h = Heap::new(0x10000, 0x10000);
        let free = h.free_bytes();
        assert_eq!(h.create_private_heap(9, 8), None);
        let a = h.create_private_heap(0, 32).unwrap();
        let b = h.create_private_heap(0, 0).unwrap();
        let p = alloc(&mut h, a, 32).unwrap();
        let q = alloc(&mut h, b, 0).unwrap();
        assert_eq!(alloc(&mut h, a, 0), None);
        assert_eq!(alloc(&mut h, b, u32::MAX), None);
        assert!(!h.free_private(b, p));
        assert_eq!(h.private_size(a, q), None);
        assert_eq!(h.msize(p), None);
        assert!(!h.owns_global_block(p));
        h.free_crt(p);
        assert_eq!(h.private_size(a, p), Some(32));
        assert!(h.destroy_private_heap(a));
        assert!(!h.destroy_private_heap(a));
        assert_eq!(h.private_size(b, q), Some(0));
        assert!(h.free_private(b, q));
        assert!(!h.free_private(b, q));
        assert_eq!(h.free_bytes(), free);
    }

    #[test]
    fn private_heap_failed_copy_restores_quota_and_page_charges() {
        let mut h = Heap::new(0x10000, 0x10000);
        let id = h.create_private_heap(1, 8192).unwrap();
        let p = alloc(&mut h, id, 32).unwrap();
        let blocker = h.alloc(8).unwrap();
        let free = h.free_bytes();
        let pages = h.page_refs.clone();
        let failed = h.resize_private(id, Some(p), 8192, false, |_, _| Err("copy"));
        assert_eq!(failed, Err("copy"));
        assert_eq!(h.private_size(id, p), Some(32));
        assert_eq!(h.free_bytes(), free);
        assert_eq!(h.page_refs, pages);
        let moved = h
            .resize_private(id, Some(p), 8192, false, |_, _| Ok::<_, ()>(()))
            .unwrap()
            .unwrap();
        assert_eq!(h.private_size(id, p), None);
        assert_eq!(h.private_size(id, moved), Some(8192));
        assert!(h.destroy_private_heap(id));
        h.free(blocker);
        assert!(h.page_refs.is_empty());
    }

    #[test]
    fn private_heap_in_place_page_transitions_are_reversible() {
        let mut h = Heap::new(0x10000, 0x10000);
        let id = h.create_private_heap(0, 0).unwrap();
        let p = alloc(&mut h, id, 8).unwrap();
        let free = h.free_bytes();
        let initial = h.page_refs.clone();
        let failed = h.resize_private(id, Some(p), 8192, true, |_, _| Err("write"));
        assert_eq!(failed, Err("write"));
        assert_eq!(h.page_refs, initial);
        assert_eq!(h.free_bytes(), free);
        for size in [4088, 4089, 8192, 4096, 8] {
            let result = h
                .resize_private(id, Some(p), size, true, |_, _| Ok::<_, ()>(()))
                .unwrap();
            assert_eq!(result, Some(p));
            assert_eq!(h.page_refs.len(), (size + 8).div_ceil(4096) as usize);
            assert!(h.page_refs.values().all(|&count| count == 1));
        }
        assert_eq!(h.free_bytes(), free);
        assert!(h.destroy_private_heap(id));
        assert!(h.page_refs.is_empty());
    }

    #[test]
    fn private_heap_and_process_release_lower_and_adjacent_arenas() {
        let mut h = Heap::new(0x3000, 0x1000);
        h.add_region(0x1000, 0x1000);
        h.add_region(0x2000, 0x1000);
        let low = h.alloc(16).unwrap();
        assert!(low < h.base());
        h.free(low);
        let id = h.create_private_heap(0, 0).unwrap();
        let p = alloc(&mut h, id, 0x2000).unwrap();
        assert_eq!(p, 0x1008);
        assert!(h.destroy_private_heap(id));
        assert_eq!(h.free, [(0x1000, 0x3000)]);
        assert!(h.page_refs.is_empty());
    }

    #[test]
    fn private_heap_rejects_inconsistent_checkpoint_totals() {
        let mut h = Heap::new(0x10000, 0x10000);
        let id = h.create_private_heap(0, 32).unwrap();
        alloc(&mut h, id, 16).unwrap();
        h.private.heaps.get_mut(&id).unwrap().used = 0;
        assert!(h.capture_snapshot().restore(None).is_err());
    }
    #[test]
    fn private_heap_mixed_owners_and_snapshots() {
        use crate::HeapSnapshot;
        use pocket_snapshot::{read_value, write_value};
        use std::collections::HashMap;
        // Deterministic fragmentation across three owners. Compare the allocator
        // against a separate list of live extents every 100 operations.

        let mut heap = Heap::new(0x10000, 0x40000);
        let free = heap.free_bytes();
        let mut seed = 10_007u32;
        let mut next = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            seed
        };
        let ids = [
            0,
            heap.create_private_heap(0, 0).unwrap(),
            heap.create_private_heap(0, 0).unwrap(),
        ];
        let mut live = Vec::new();
        for i in 0..10_000 {
            let id = ids[next() as usize % 3];
            let n = next() % 9000;
            if live.is_empty() || next() % 100 < 48 {
                let a = if id == 0 {
                    heap.alloc(n)
                } else {
                    heap.resize_private(id, None, n, false, |_, _| Ok::<_, ()>(()))
                        .unwrap()
                };
                if let Some(p) = a {
                    live.push((id, p, n));
                }
            } else {
                let j = next() as usize % live.len();
                let (h, p, old) = live[j];
                if h != 0 && next() < u32::MAX / 3 {
                    let a = heap
                        .resize_private(h, Some(p), n, false, |_, len| {
                            assert_eq!(len, old);
                            Ok::<_, ()>(())
                        })
                        .unwrap();
                    if let Some(new) = a {
                        live[j] = (h, new, n);
                    }
                } else {
                    live.swap_remove(j);
                    if h == 0 {
                        heap.free(p);
                    } else {
                        assert!(heap.free_private(h, p));
                    }
                }
            }
            if i % 100 == 0 {
                let mut counts = HashMap::new();
                let mut size = 0;
                for &(_, p, n) in &live {
                    let len = Heap::chunk_size(n).unwrap();
                    size += len;
                    for page in Heap::page_range(p - super::HEAP_HEADER_BYTES, len).unwrap() {
                        *counts.entry(page).or_insert(0) += 1;
                    }
                }
                assert_eq!(heap.free_bytes() + size, free);
                assert_eq!(counts, heap.page_refs);
                let value = heap.capture_snapshot();
                let mut bytes = Vec::new();
                write_value(&mut bytes, &value).unwrap();
                heap = read_value::<HeapSnapshot>(bytes.as_slice(), bytes.len() as u64)
                    .unwrap()
                    .restore(None)
                    .unwrap();
            }
        }
        for (id, p, _) in live {
            if id == 0 {
                heap.free(p);
            }
        }
        for &id in &ids[1..] {
            assert!(heap.destroy_private_heap(id));
        }
        assert_eq!(heap.free_bytes(), free);
        assert!(heap.page_refs.is_empty());
    }
}
