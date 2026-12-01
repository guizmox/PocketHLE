//! Host thread lifecycle for child guest processes.
use pocket_kernel::handles::HandleTable;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

pub struct ChildJob<T> {
    pub table: HandleTable,
    pub thread: JoinHandle<T>,
}

/// Joining is also the last owner-side failure boundary for an unwound CPU.
fn join<T>(job: ChildJob<T>) -> bool {
    if job.thread.join().is_ok() {
        return false;
    }
    job.table.complete_process_exit(0xc0000005);
    job.table.set_exit(Some(0), 0xc0000005);
    job.table.mark_inactive();
    true
}

/// Returns whether a worker panicked, allowing each host to publish its diagnostic.
pub fn finish<T>(children: &mut Vec<ChildJob<T>>, stop_all: &AtomicBool) -> bool {
    let mut panicked = false;
    for job in children.drain(..) {
        if !job.table.start_allowed() {
            job.table
                .terminate_remote_process(job.table.process_id(), 0xc0000001);
            job.table.allow_start();
        }
        if join(job) {
            stop_all.store(true, Ordering::Release);
            panicked = true;
        }
    }
    panicked
}

pub fn reap<T>(children: &mut Vec<ChildJob<T>>) -> bool {
    let mut panicked = false;
    let mut index = 0;
    while index < children.len() {
        if children[index].thread.is_finished() {
            let job = children.swap_remove(index);
            panicked |= join(job);
        } else {
            index += 1;
        }
    }
    panicked
}
