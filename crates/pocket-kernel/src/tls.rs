//! Save the active CE KData TLS window at guest thread switches.
use crate::{Cpu, KernelError, KernelState, TLS_SLOT_COUNT, USER_KDATA_TLS_ARRAY_VA};

impl KernelState {
    pub fn current_guest_thread_id(&self) -> u32 {
        match self.current_thread.checked_sub(1) {
            None => self.object_handles.thread_id(0).unwrap_or(1),
            Some(i) => self
                .threads
                .get(i)
                .map(|t| t.id)
                .filter(|id| *id != 0)
                .unwrap_or(2 + i as u32),
        }
    }

    fn tls_thread_finished(&self, thread: usize) -> bool {
        if thread == 0 {
            self.main_thread.exit_code.is_some()
        } else {
            self.threads.get(thread - 1).is_some_and(|t| t.finished)
        }
    }

    pub fn sync_thread_tls(&mut self, cpu: &mut dyn Cpu) -> Result<(), KernelError> {
        // A main-thread ID lookup takes the shared handle-table lock. Avoid
        // it in the slice hot path. Snapshot restore invalidates the cache.
        let pid = self.object_handles.process_id();
        if self.current_thread == 0
            && self.tls_owner == 0
            && self.inline_kernel_ids.is_some_and(|ids| ids.0 == pid)
        {
            return Ok(());
        }
        let tid = self.current_guest_thread_id();
        if self.inline_kernel_ids != Some((pid, tid)) {
            // Inline CE accessors bypass coredll in every shell. FMOD, for
            // example, uses SH_CURTHREAD to avoid waiting on its own mixer.
            let mut bytes = [0u8; 8];
            bytes[..4].copy_from_slice(&tid.to_le_bytes());
            bytes[4..].copy_from_slice(&pid.to_le_bytes());
            cpu.write_mem(crate::USER_KDATA_STRUCT_VA + 8, &bytes)?;
            // If restoring the TLS window fails, a retry (even on the old
            // thread) must republish its IDs before guest execution.
            self.inline_kernel_ids = None;
        }
        if self.tls_owner != self.current_thread {
            self.switch_tls_window(cpu)?;
        }
        self.inline_kernel_ids = Some((pid, tid));
        Ok(())
    }

    fn switch_tls_window(&mut self, cpu: &mut dyn Cpu) -> Result<(), KernelError> {
        let raw = cpu.read_mem(USER_KDATA_TLS_ARRAY_VA, TLS_SLOT_COUNT * 4)?;
        let mut outgoing = [0u32; TLS_SLOT_COUNT as usize];
        for (value, bytes) in outgoing.iter_mut().zip(raw.chunks_exact(4)) {
            *value = u32::from_le_bytes(bytes.try_into().unwrap());
        }
        let incoming = self
            .thread_tls
            .get(&self.current_thread)
            .copied()
            .unwrap_or([0; TLS_SLOT_COUNT as usize]);
        let mut bytes = [0u8; TLS_SLOT_COUNT as usize * 4];
        for (value, dst) in incoming.iter().zip(bytes.chunks_exact_mut(4)) {
            dst.copy_from_slice(&value.to_le_bytes());
        }
        // Publish ownership only after the target window has been restored.
        cpu.write_mem(USER_KDATA_TLS_ARRAY_VA, &bytes)?;
        if !self.tls_thread_finished(self.tls_owner) {
            self.thread_tls.insert(self.tls_owner, outgoing);
        }
        self.thread_tls.remove(&self.current_thread);
        self.tls_owner = self.current_thread;
        Ok(())
    }

    pub fn clear_tls_slot(&mut self, cpu: &mut dyn Cpu, slot: u32) -> Result<(), KernelError> {
        // Slot values are opaque pointers: clear storage, never free pointees.
        cpu.write_mem(USER_KDATA_TLS_ARRAY_VA + slot * 4, &[0; 4])?;
        for values in self.thread_tls.values_mut() {
            values[slot as usize] = 0;
        }
        Ok(())
    }

    pub(crate) fn reclaim_finished_tls(&mut self) {
        let main_finished = self.main_thread.exit_code.is_some();
        let threads = &self.threads;
        self.thread_tls.retain(|&thread, _| {
            if thread == 0 {
                !main_finished
            } else {
                !threads.get(thread - 1).is_some_and(|t| t.finished)
            }
        });
    }
}
