//! Shared storage ABI for guest WinCE/MFC continuations. Plans are transient;
//! the heap and export roots remain the only serialized source of truth.
use crate::{Heap, KernelError};
use pocket_cpu::{Cpu, Prot};
use std::collections::{HashMap, HashSet};
pub const BYTES: u32 = 256;
pub const WINCE_ROOT: &str = "__PocketHLE_WinCE_Frame:";
pub const MFC_ROOT: &str = "__PocketHLE_MFC_Frame:";
pub const WINCE_MAGIC: u32 = 0x57434501;
pub const MFC_MAGIC: u32 = 0x4d464303;
pub const WINCE_CONTINUE: &str = "__PocketHLE_WinCE_Continue";
pub const MFC_CONTINUE: &str = "__PocketHLE_MFC_Continue";
#[derive(Clone, Copy)]
pub struct Storage {
    pub magic: u32,
    pub sp: u32,
    pub thunk: u32,
    pub callback_sp: u32,
    pub temporary: u32,
}
pub fn inspect(cpu: &mut dyn Cpu, heap: &Heap, p: u32) -> Result<Storage, KernelError> {
    if heap.msize(p).is_none_or(|n| n < BYTES) {
        return Err(KernelError::Dispatch(
            "Invalid callback storage owner".into(),
        ));
    }
    cpu.check_guest_access(p, 48, Prot::READ)?;
    let b = cpu.read_mem(p, 48)?;
    let word = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
    let s = Storage {
        magic: word(0),
        sp: word(24),
        thunk: word(36),
        callback_sp: word(32),
        temporary: word(40),
    };
    if !matches!(s.magic, WINCE_MAGIC | MFC_MAGIC)
        || s.temporary == p
        || (s.temporary != 0 && heap.msize(s.temporary).is_none())
    {
        return Err(KernelError::Dispatch(
            "Invalid callback storage or temporary".into(),
        ));
    }
    Ok(s)
}
/// A terminated thread does not run guest callbacks or write restore guards
/// into an abandoned stack. Validate all roots and aliases before freeing any.
pub(crate) fn retire(
    cpu: &mut dyn Cpu,
    heap: &mut Heap,
    exports: &mut HashMap<u32, HashMap<String, u32>>,
    finished: impl Fn(usize) -> bool,
) -> Result<(), KernelError> {
    let mut all = HashMap::<u32, Storage>::new();
    let mut dead = HashSet::new();
    let mut owners = HashMap::new();
    for names in exports.values() {
        for (key, &p) in names {
            let Some((rest, magic)) = key
                .strip_prefix(WINCE_ROOT)
                .map(|s| (s, WINCE_MAGIC))
                .or_else(|| key.strip_prefix(MFC_ROOT).map(|s| (s, MFC_MAGIC)))
            else {
                continue;
            };
            let mut fields = rest.split(':');
            let invalid = || KernelError::Dispatch("Invalid callback root identity".into());
            let (Some(t), Some(sp), Some(thunk), None) =
                (fields.next(), fields.next(), fields.next(), fields.next())
            else {
                return Err(invalid());
            };
            let thread = t.parse::<usize>().map_err(|_| invalid())?;
            let sp = u32::from_str_radix(sp, 16).map_err(|_| invalid())?;
            let thunk = u32::from_str_radix(thunk, 16).map_err(|_| invalid())?;
            let storage = match all.get(&p) {
                Some(s) => *s,
                None => {
                    let s = inspect(cpu, heap, p)?;
                    all.insert(p, s);
                    s
                }
            };
            let (root, continuation) = if magic == WINCE_MAGIC {
                (WINCE_ROOT, WINCE_CONTINUE)
            } else {
                (MFC_ROOT, MFC_CONTINUE)
            };
            let canonical = format!("{root}{thread}:{:08x}:{:08x}", storage.sp, storage.thunk);
            let alias = storage.callback_sp != 0
                && sp == storage.callback_sp
                && names.get(continuation) == Some(&thunk);
            if storage.magic != magic
                || names.get(&canonical) != Some(&p)
                || !(alias || (storage.sp == sp && storage.thunk == thunk))
                || owners.insert(p, thread).is_some_and(|t| t != thread)
            {
                return Err(invalid());
            }
            if storage.callback_sp != 0 {
                let target = *names.get(continuation).ok_or_else(invalid)?;
                if names.get(&format!(
                    "{root}{thread}:{:08x}:{target:08x}",
                    storage.callback_sp
                )) != Some(&p)
                {
                    return Err(invalid());
                }
            }
            if finished(thread) {
                dead.insert(p);
            }
        }
    }
    let mut temporary = HashSet::new();
    for s in all.values() {
        if s.temporary != 0 && (all.contains_key(&s.temporary) || !temporary.insert(s.temporary)) {
            return Err(KernelError::Dispatch(
                "Callback storage has conflicting owners".into(),
            ));
        }
    }
    for names in exports.values_mut() {
        names.retain(|_, p| !dead.contains(p));
    }
    for p in dead {
        let s = all[&p];
        if s.temporary != 0 {
            heap.free(s.temporary);
        }
        heap.free(p);
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use pocket_cpu::{stub::StubCpu, Cpu};
    type Fixture = (StubCpu, Heap, HashMap<u32, HashMap<String, u32>>, u32, u32);
    fn fixture() -> Fixture {
        let mut cpu = StubCpu::new();
        cpu.map_region(0x10000, 0x10000, Prot::READ | Prot::WRITE)
            .unwrap();
        let mut heap = Heap::new(0x10000, 0x10000);
        let frame = heap.alloc(BYTES).unwrap();
        let temp = heap.alloc(64).unwrap();
        let mut b = [0u8; 48];
        for (i, v) in [(0, WINCE_MAGIC), (24, 0x9000), (36, 0x70000000), (40, temp)] {
            b[i..i + 4].copy_from_slice(&v.to_le_bytes());
        }
        cpu.write_mem(frame, &b).unwrap();
        let exports = HashMap::from([(
            1,
            HashMap::from([(format!("{WINCE_ROOT}1:00009000:70000000"), frame)]),
        )]);
        (cpu, heap, exports, frame, temp)
    }
    #[test]
    fn killed_thread_storage_releases_once_without_touching_live_threads() {
        let (mut cpu, mut heap, mut names, frame, temp) = fixture();
        let before = heap.free_bytes();
        retire(&mut cpu, &mut heap, &mut names, |_| false).unwrap();
        assert_eq!(heap.free_bytes(), before);
        retire(&mut cpu, &mut heap, &mut names, |t| t == 1).unwrap();
        assert!(heap.msize(frame).is_none() && heap.msize(temp).is_none());
        assert!(names[&1].is_empty());
        let free = heap.free_bytes();
        retire(&mut cpu, &mut heap, &mut names, |_| true).unwrap();
        assert_eq!(free, heap.free_bytes());
    }
    #[test]
    fn corrupt_header_is_rejected_before_roots_or_allocations_change() {
        let (mut cpu, mut heap, mut names, frame, temp) = fixture();
        cpu.write_mem(frame + 40, &frame.to_le_bytes()).unwrap();
        assert!(retire(&mut cpu, &mut heap, &mut names, |_| true).is_err());
        assert!(heap.msize(frame).is_some() && heap.msize(temp).is_some());
        assert_eq!(names[&1].len(), 1);
    }
}
