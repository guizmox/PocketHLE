//! Win32 and Winsock keep separate error channels per guest thread.
//! Keep absence distinct from an explicit zero for DLL callbacks and APIs
//! that supply their own fallback when no error was recorded.
use crate::KernelState;

impl KernelState {
    pub fn recorded_error(&self, thread: usize) -> Option<u32> {
        self.thread_last_errors.get(&thread).copied()
    }

    pub fn last_error(&self) -> u32 {
        self.recorded_error(self.current_thread).unwrap_or(0)
    }

    pub fn set_last_error(&mut self, code: u32) {
        self.thread_last_errors.insert(self.current_thread, code);
    }

    pub(crate) fn restore_thread_error(&mut self, thread: usize, saved: Option<u32>) {
        if let Some(code) = saved {
            self.thread_last_errors.insert(thread, code);
        } else {
            self.thread_last_errors.remove(&thread);
        }
    }

    pub fn winsock_error(&self) -> u32 {
        self.winsock_last_errors
            .get(&self.current_thread)
            .copied()
            .unwrap_or(0)
    }

    pub fn set_winsock_error(&mut self, code: u32) {
        self.winsock_last_errors.insert(self.current_thread, code);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn callback_restores_the_original_thread_even_after_a_switch() {
        let mut k = crate::test_support::fresh_kernel();
        let absent = k.recorded_error(0);
        k.set_last_error(5);
        k.current_thread = 1;
        k.set_last_error(9);
        k.restore_thread_error(0, absent);
        assert_eq!(k.recorded_error(0), None);
        k.restore_thread_error(0, Some(0));
        assert_eq!(k.recorded_error(0), Some(0));
        assert_eq!(k.last_error(), 9);
    }

    #[test]
    fn error_channels_are_independent_across_threads_and_zero_is_recorded() {
        let mut k = crate::test_support::fresh_kernel();
        assert_eq!(k.recorded_error(0), None);
        k.set_last_error(0);
        k.set_winsock_error(10093);
        k.current_thread = 1;
        assert_eq!(k.recorded_error(1), None);
        assert_eq!(k.winsock_error(), 0);
        k.set_last_error(87);
        k.set_winsock_error(10035);
        assert_eq!(k.last_error(), 87);
        k.current_thread = 0;
        assert_eq!(k.recorded_error(0), Some(0));
        assert_eq!(k.winsock_error(), 10093);
        k.current_thread = 1;
        assert_eq!(k.winsock_error(), 10035);
    }
}
