//! The first time slice of a process made by `CreateProcess`.
//!
//! The primary thread of a new Windows CE process has the priority of the
//! thread that made it. Threads of equal priority take turns, and a turn ends
//! when the thread blocks or its quantum is over. The new program therefore
//! gets through its startup, such as opening the objects its parent waits to
//! use, before `CreateProcess` returns. Processes run on separate host threads
//! here, so without this the parent would race ahead of a program that has not
//! executed anything yet.
use crate::handles::HandleTable;
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

/// `None` until the process runs its first instruction.
pub(crate) type Table = HashMap<u32, Option<Instant>>;

/// The default Windows CE thread quantum.
const QUANTUM: Duration = Duration::from_millis(100);
/// Host setup, such as opening the audio device, is not guest time. Still
/// never hold the parent for long.
const HOST_START_LIMIT: Duration = Duration::from_secs(1);

impl HandleTable {
    /// Release the process and give it the processor.
    pub fn allow_start_first(&self) {
        self.with_first_slices(|table| table.insert(self.process_id(), None));
        self.allow_start();
    }

    pub(crate) fn begin_first_slice(&self) -> bool {
        self.with_first_slices(|table| match table.get_mut(&self.process_id()) {
            Some(started) => {
                *started = Some(Instant::now());
                true
            }
            None => false,
        })
    }

    /// The process blocked, slept or ended.
    pub(crate) fn end_first_slice(&self) {
        self.with_first_slices(|table| table.remove(&self.process_id()));
    }

    fn in_first_slice(&self, released: Instant) -> bool {
        self.with_first_slices(|table| match table.get(&self.process_id()) {
            Some(Some(started)) => started.elapsed() < QUANTUM,
            Some(None) => released.elapsed() < HOST_START_LIMIT,
            None => false,
        })
    }

    /// Called by the parent without the execution gate.
    pub(crate) fn wait_first_slice(&self) {
        let released = Instant::now();
        while self.in_first_slice(released) {
            std::thread::sleep(Duration::from_millis(1));
        }
        self.end_first_slice();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_parent_resumes_when_its_child_blocks_or_uses_up_the_quantum() {
        let mut parent = HandleTable::default();
        let (_, child) = parent.new_child().unwrap();
        // Not created through CreateProcess: nobody waits.
        assert!(!child.begin_first_slice());
        child.wait_first_slice();

        child.allow_start_first();
        let worker = {
            let child = child.clone();
            std::thread::spawn(move || {
                assert!(child.begin_first_slice());
                std::thread::sleep(Duration::from_millis(5));
                child.end_first_slice();
            })
        };
        child.wait_first_slice();
        worker.join().unwrap();

        // A program that never blocks shares the processor after its quantum.
        child.allow_start_first();
        assert!(child.begin_first_slice());
        let started = Instant::now();
        child.wait_first_slice();
        assert!(started.elapsed() >= Duration::from_millis(95));

        child.allow_start_first();
        child.mark_inactive();
        assert!(!child.in_first_slice(Instant::now()));
    }
}
