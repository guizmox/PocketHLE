//! Per-process membership, configuration inheritance and pending requests.
use super::Replies;
use pocket_core::{DeviceRestoreGroup, SessionSnapshot};
use std::{
    sync::{mpsc::Sender, Arc},
    time::Duration,
};

pub type Reply = Sender<Result<u64, String>>;
#[derive(Clone)]
struct ExecutionSettings {
    experimental_vfp: bool,
    pocketpc_processor: String,
    pocketpc_gpu_timing: bool,
    gizmondo_real_speed: bool,
}

#[derive(Default)]
pub struct ProcessSnapshots {
    pub domain: pocket_core::checkpoint_domain::CheckpointDomain<pocket_core::ProcessCheckpoint>,
    pub participant:
        Option<pocket_core::checkpoint_domain::Participant<pocket_core::ProcessCheckpoint>>,
    pub restore_group: Option<Arc<DeviceRestoreGroup>>,
    pub restore: Option<SessionSnapshot>,
    pub launch_config: Option<pocket_library::LauncherConfig>,
    execution_settings: Option<ExecutionSettings>,
    pub managed_restore: Option<pocket_netcf::snapshot::ManagedSnapshot>,
    pub requests: Vec<Reply>,
    pub synchronous_launch: bool,
}
impl ProcessSnapshots {
    pub fn program_path(&self) -> Option<&str> {
        self.restore
            .as_ref()
            .map(SessionSnapshot::program_path)
            .or_else(|| self.managed_restore.as_ref().map(|s| s.program_path()))
    }
    /// Each process in a session must use the execution settings selected at launch.
    pub fn pin_execution_settings(&mut self, config: &mut pocket_library::LauncherConfig) {
        let settings = self
            .execution_settings
            .get_or_insert_with(|| ExecutionSettings {
                experimental_vfp: config.experimental_vfp,
                pocketpc_processor: config.pocketpc_processor.clone(),
                pocketpc_gpu_timing: config.pocketpc_gpu_timing,
                gizmondo_real_speed: config.gizmondo_real_speed,
            });
        config.experimental_vfp = settings.experimental_vfp;
        config
            .pocketpc_processor
            .clone_from(&settings.pocketpc_processor);
        config.pocketpc_gpu_timing = settings.pocketpc_gpu_timing;
        config.gizmondo_real_speed = settings.gizmondo_real_speed;
    }

    pub fn child(&self) -> Self {
        let mut child = Self::default();
        child.domain = self.domain.clone();
        child.launch_config = self.launch_config.clone();
        child.execution_settings = self.execution_settings.clone();
        child
    }
    pub fn requested(&self, pid: u32, active: bool) -> bool {
        self.synchronous_launch
            || self.domain.requested(pid)
            || (active && !self.requests.is_empty())
    }
    /// A completed child may hand focus back during input delivery.
    /// Check the current owner immediately before requesting a checkpoint.
    pub fn request_if_foreground(
        &mut self,
        pid: u32,
        state: &pocket_core::kernel::KernelState,
        foreground: &std::sync::atomic::AtomicU32,
    ) {
        if foreground.load(std::sync::atomic::Ordering::Acquire) == pid {
            self.request(pid, state);
        }
    }

    pub fn request(&mut self, pid: u32, state: &pocket_core::kernel::KernelState) {
        if self.requests.is_empty() || self.domain.requested(pid) {
            return;
        }
        let processes = state.object_handles.checkpoint_process_ids();
        if processes.len() > 1 || pid != 1 {
            if let Err(error) = self.domain.request(pid, processes, Duration::from_secs(10)) {
                Replies::take(&mut self.requests).finish(Err(error));
            }
        }
    }
    pub fn process_stopped(&self, summary: &str) {
        if let Some(group) = &self.restore_group {
            group.cancel(format!(
                "process stopped before device restore completed: {summary}"
            ));
        }
    }

    pub fn register(&mut self, pid: u32) -> Result<(), String> {
        self.participant = Some(self.domain.register(pid)?);
        Ok(())
    }
}
impl Drop for ProcessSnapshots {
    fn drop(&mut self) {
        drop(Replies::take(&mut self.requests));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{channel, TryRecvError};

    #[test]
    fn child_inherits_domain_and_pinned_settings_but_not_its_parents_requests() {
        let mut parent = ProcessSnapshots::default();
        let mut config = pocket_library::LauncherConfig::default();
        config.experimental_vfp = true;
        config.pocketpc_gpu_timing = true;
        config.gizmondo_real_speed = true;
        config.pocketpc_processor = "pxa270".into();
        parent.pin_execution_settings(&mut config);
        parent.register(1).unwrap();
        let (reply, rx) = channel();
        parent.requests.push(reply);
        let mut child = parent.child();
        config = Default::default();
        child.pin_execution_settings(&mut config);
        assert!(config.experimental_vfp);
        assert!(config.gizmondo_real_speed);
        assert!(config.pocketpc_gpu_timing);
        assert_eq!(config.pocketpc_processor, "pxa270");
        assert!(!child.requested(2, true));
        assert!(!parent.requested(1, false));
        assert!(parent.requested(1, true));
        child.register(2).unwrap();
        parent
            .domain
            .request(1, [1, 2], Duration::from_secs(2))
            .unwrap();
        assert!(child.requested(2, false));
        drop(child);
        assert_eq!(rx.try_recv(), Err(TryRecvError::Empty));
        drop(parent);
        assert_eq!(
            rx.try_recv(),
            Ok(Err("Snapshot capture was interrupted".into()))
        );
        assert_eq!(rx.try_recv(), Err(TryRecvError::Disconnected));
    }

    #[test]
    fn failed_duplicate_registration_preserves_existing_membership() {
        let mut process = ProcessSnapshots::default();
        process.register(1).unwrap();
        assert!(process.register(1).is_err());
        process
            .domain
            .request(1, [1], Duration::from_secs(2))
            .unwrap();
        assert!(process.requested(1, false));
    }
}
