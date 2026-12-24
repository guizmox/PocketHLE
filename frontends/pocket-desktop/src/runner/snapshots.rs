//! Desktop adapters for the shared session engine. No checkpoint codec lives here.
use super::*;
use pocket_session::snapshot::{Child, Host, ProcessSnapshots};

impl Host for RunHook {
    fn snapshots(&mut self) -> &mut ProcessSnapshots {
        &mut self.snapshots
    }
    fn control(&self) -> pocket_session::Control {
        pocket_session::Control {
            stop: self.stop_all.clone(),
            error: self.session_error.clone(),
            foreground: self.foreground.clone(),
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
        let runner = self
            .launch_context
            .as_ref()
            .ok_or("missing desktop launch context")?
            .runner
            .clone();
        let hook = self.child_hook();
        let job = child.spawn(hook, self.control(), move |request, hook| {
            runner.run_request(request, hook)
        })?;
        self.children.push(job);
        Ok(())
    }
    fn reap_children(&mut self) {
        RunHook::reap_children(self);
    }
    fn reset_foreground(&mut self) {
        self.reset_process();
    }
    fn fail(&mut self, error: String) {
        self.lifecycle.runtime_error = Some(error.clone());
        self.control().fail(error);
    }
}
