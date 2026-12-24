//! Android process adapters for the same checkpoint engine used by Desktop.
use super::*;
use pocket_session::snapshot::{Child, Host, ProcessSnapshots};
impl Host for SessionHook {
    fn snapshots(&mut self) -> &mut ProcessSnapshots {
        &mut self.snapshots
    }
    fn control(&self) -> pocket_session::Control {
        pocket_session::Control {
            stop: self.stop_all.clone(),
            foreground: self.foreground.clone(),
            error: self.state.session_error.clone(),
        }
    }
    fn pid(&self) -> u32 {
        self.pid
    }
    fn launch_context(&self) -> Option<pocket_session::LaunchContext> {
        self.launch_context
            .as_ref()
            .map(LaunchContext::snapshot_context)
    }
    fn spawn(&mut self, child: Child) -> Result<(), String> {
        let hook = self.child_hook();
        let job = child.spawn(hook, self.control(), run_request)?;
        self.children.push(job);
        Ok(())
    }
    fn reap_children(&mut self) {
        SessionHook::reap_children(self);
    }
    fn reset_foreground(&mut self) {
        self.frames.reset_preserving_overlay();
        self.last_shared = None;
    }
    fn fail(&mut self, error: String) {
        self.lifecycle.runtime_error = Some(error.clone());
        self.control().fail(error);
    }
}
