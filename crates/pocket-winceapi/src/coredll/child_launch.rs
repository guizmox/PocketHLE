//! Commit a runner acknowledgement to the caller before releasing the child.
//! The startup gate is independent of the primary thread's suspend count.
use super::{close_owned_handle, HandleObject, KernelState, ERROR_INVALID_HANDLE};
use pocket_kernel::handles::HandleTable;

pub(super) enum ReturnedHandles {
    Both,
    Process,
    None,
}

/// Own the startup gate from the moment the reply is consumed. In particular,
/// a guest memory fault during output must not strand a waiting host thread.
pub(super) struct ReadyChild {
    pub(super) handle: u32,
    thread: u32,
    tid: u32,
    table: HandleTable,
    published: bool,
}

impl ReadyChild {
    pub(super) fn take(
        kernel: &mut KernelState,
        key: (usize, u32, u32),
    ) -> Option<Result<Self, u32>> {
        let reply = kernel.launches.take_reply(&key)?;
        Some(reply.and_then(|handle| {
            let table = kernel
                .object_handles
                .child(handle)
                .ok_or(ERROR_INVALID_HANDLE)?;
            // Both APIs publish the same adjacent process/thread pair.
            let (Some(thread), Some(tid)) = (handle.checked_add(1), table.thread_id(0)) else {
                cancel_held_start(&table);
                return Err(ERROR_INVALID_HANDLE);
            };
            Ok(Self {
                handle,
                thread,
                tid,
                table,
                published: false,
            })
        }))
    }

    pub(super) fn process_information(&self) -> [u8; 16] {
        let words = [self.handle, self.thread, self.table.process_id(), self.tid];
        let mut info = [0; 16];
        for (slot, word) in info.chunks_exact_mut(4).zip(words) {
            slot.copy_from_slice(&word.to_le_bytes());
        }
        info
    }

    pub(super) fn publish(mut self, kernel: &mut KernelState, returned: ReturnedHandles) {
        let handle = self.handle;
        let thread = self.thread;
        kernel
            .object_handles
            .bind(handle, HandleObject::ChildProcess(handle));
        kernel
            .object_handles
            .bind(thread, HandleObject::ChildThread(handle));
        kernel.child_processes.insert(
            handle,
            pocket_kernel::ChildProcess {
                thread_handle: thread,
                exit_code: self.table.exit_code(self.table.process_id(), None),
                process_handle_closed: false,
                thread_handle_closed: false,
            },
        );
        if !matches!(returned, ReturnedHandles::Both) {
            close_owned_handle(kernel, thread);
        }
        if matches!(returned, ReturnedHandles::None) {
            close_owned_handle(kernel, handle);
        }
        self.table.allow_start();
        self.published = true;
    }
}

impl Drop for ReadyChild {
    fn drop(&mut self) {
        if !self.published {
            cancel_held_start(&self.table);
        }
    }
}

fn cancel_held_start(table: &HandleTable) {
    // Service launchers can have released the child independently.
    if !table.start_allowed() {
        table.terminate_remote_process(table.process_id(), 0xc0000001);
        table.allow_start();
    }
}

#[cfg(test)]
#[path = "child_launch_tests.rs"]
mod tests;
