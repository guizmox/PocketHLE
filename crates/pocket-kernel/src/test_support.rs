//! A minimal guest process for WinCE handler tests. Keep the loader as the
//! only production constructor of KernelState.
use crate::{initial_state, Heap, KernelState};

pub fn fresh_kernel() -> KernelState {
    initial_state::InitialState {
        fibers: Default::default(),
        heap: Heap::new(0x5000_0000, 0x10000),
        main_thread: crate::MainThreadState::default(),
        mapped_views: Default::default(),
        resources: vec![],
        image_base: 0,
        image_size: 0,
        image_entry: 0,
        dynamic_exports: std::collections::HashMap::new(),
        image_imports: Vec::new(),
        image_metadata: Default::default(),
        module_search_dirs: Vec::new(),
        registry: crate::registry::Registry::new(),
    }
    .build()
}

impl KernelState {
    pub fn tls_window_owner(&self) -> usize {
        self.tls_owner
    }
    pub fn cached_kernel_ids(&self) -> Option<(u32, u32)> {
        self.inline_kernel_ids
    }
    pub fn has_saved_tls_window(&self, thread: usize) -> bool {
        self.thread_tls.contains_key(&thread)
    }
    pub fn force_repeat_deadline(&mut self, deadline: u64) {
        self.key_repeat_next_ms = Some(deadline);
    }
    pub fn repeat_cursor(&self) -> usize {
        self.key_repeat_cursor
    }
    pub fn has_recorded_errors(&self) -> bool {
        !self.thread_last_errors.is_empty()
    }
}
