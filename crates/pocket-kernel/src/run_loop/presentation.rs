//! Input stays responsive while direct framebuffer writes slow down readback.
use super::*;

#[derive(Default)]
pub(super) struct Presentation {
    last_present: Option<Instant>,
    presented_frame: u64,
    direct_frames: u64,
    last_direct_present: Option<Instant>,
    last_input: Option<Instant>,
}

impl Presentation {
    pub(super) fn new(state: &KernelState) -> Self {
        Self {
            presented_frame: state.framebuffer.frame_counter,
            direct_frames: state.display_sync.direct_frames,
            ..Self::default()
        }
    }

    fn input_due(&self, now: Instant) -> bool {
        self.last_input
            .is_none_or(|then| now.duration_since(then) >= FRONTEND_POLL_INTERVAL)
    }

    fn readback_due(&mut self, now: Instant, counter: u64, direct: u64, launch: bool) -> bool {
        if direct != self.direct_frames {
            self.direct_frames = direct;
            self.last_direct_present = Some(now);
        }
        let interval = match self.last_direct_present {
            Some(then) if now.duration_since(then) < DIRECT_PRESENT_TRUST => PRESENT_POLL_BACKOFF,
            _ => PRESENT_POLL_INTERVAL,
        };
        launch
            || counter != self.presented_frame
            || self
                .last_present
                .is_none_or(|then| now.duration_since(then) >= interval)
    }

    pub(super) fn poll_suspended(
        &mut self,
        cpu: &mut dyn Cpu,
        process: &mut Process,
        frame_hook: &mut Option<&mut dyn FrameHook>,
        point: ResumePoint,
        gate: &Mutex<()>,
    ) -> bool {
        let now = Instant::now();
        if self.input_due(now) {
            self.last_input = Some(now);
            if let Some(hook) = frame_hook.as_deref_mut() {
                let started = Instant::now();
                if process.state.poll_host_input(hook) == FrameAction::Stop {
                    return false;
                }
                checkpoint(cpu, process, hook, point, gate);
                process.state.exclude_frontend_time(started);
            }
        }
        !process.state.should_stop
    }

    pub(super) fn poll(
        &mut self,
        cpu: &mut dyn Cpu,
        process: &mut Process,
        dispatcher: &mut dyn Dispatcher,
        hook: &mut dyn FrameHook,
        point: ResumePoint,
        gate: &Mutex<()>,
    ) -> Result<bool, KernelError> {
        let counter = process.state.framebuffer.frame_counter;
        let now = Instant::now();
        if self.readback_due(
            now,
            counter,
            process.state.display_sync.direct_frames,
            process.state.launches.pending.is_some(),
        ) {
            self.last_present = Some(now);
            sync_guest_framebuffer(cpu, &mut process.state);
            process.state.composite_controls();
        } else if !self.input_due(now) {
            return Ok(true);
        }
        self.last_input = Some(now);
        process.state.sync_backlight();
        process.state.sync_power_notifications();
        dispatcher.finish_presentation(cpu, &mut process.state)?;
        let action = process.state.poll_host_input(hook);
        checkpoint(cpu, process, hook, point, gate);
        self.presented_frame = process.state.framebuffer.frame_counter;
        match action {
            FrameAction::Stop => {
                log::info!("frame hook requested stop");
                return Ok(false);
            }
            FrameAction::ContinueInBackground if !process.state.should_stop => {
                // The execution gate is released here. A busy background
                // message pump must give other guests a chance to run.
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            FrameAction::Continue | FrameAction::ContinueInBackground => {}
        }
        process.state.exclude_frontend_time(now);
        Ok(true)
    }
}

fn checkpoint(
    cpu: &mut dyn Cpu,
    process: &mut Process,
    hook: &mut dyn FrameHook,
    point: ResumePoint,
    gate: &Mutex<()>,
) {
    if !process.state.should_stop && hook.checkpoint_requested() {
        let _guard = hook
            .checkpoint_requires_execution_gate()
            .then(|| gate.lock().unwrap_or_else(|e| e.into_inner()));
        hook.on_checkpoint(cpu, process, point);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_frame_changed_pixels_and_launch_bypass_the_timer() {
        let now = Instant::now();
        let mut p = Presentation::default();
        assert!(p.readback_due(now, 0, 0, false));
        p.last_present = Some(now);
        assert!(!p.readback_due(now, 0, 0, false));
        assert!(p.readback_due(now, 1, 0, false));
        assert!(p.readback_due(now, 0, 0, true));
        assert!(p.readback_due(now + PRESENT_POLL_INTERVAL, 0, 0, false));
    }

    #[test]
    fn direct_frames_do_not_slow_input_and_the_lease_expires() {
        let now = Instant::now();
        let mut p = Presentation {
            last_present: Some(now),
            last_input: Some(now),
            ..Presentation::default()
        };
        assert!(!p.readback_due(now, 0, 1, false));
        assert!(!p.input_due(now));
        assert!(p.input_due(now + FRONTEND_POLL_INTERVAL));
        assert!(!p.readback_due(now + FRONTEND_POLL_INTERVAL, 0, 1, false));
        assert!(p.readback_due(now + PRESENT_POLL_BACKOFF, 0, 1, false));
        let expiry = now + DIRECT_PRESENT_TRUST;
        p.last_present = Some(expiry - PRESENT_POLL_INTERVAL);
        assert!(!p.readback_due(expiry - Duration::from_nanos(1), 0, 1, false));
        assert!(p.readback_due(expiry, 0, 1, false));
    }

    #[test]
    fn another_direct_write_renews_the_backoff() {
        let now = Instant::now();
        let mut p = Presentation::default();
        assert!(p.readback_due(now, 1, 1, false));
        p.presented_frame = 1;
        p.last_present = Some(now + DIRECT_PRESENT_TRUST - PRESENT_POLL_INTERVAL);
        assert!(!p.readback_due(now + DIRECT_PRESENT_TRUST, 1, 2, false));
    }
}
