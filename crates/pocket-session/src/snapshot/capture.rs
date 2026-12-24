//! Native checkpoint dispatch and capture. CPU resources stay on their owner thread.
use super::{
    archive::{write_checkpoint, Archive},
    wait_for_child, Host, ProcessSnapshots, Replies,
};
use pocket_core::{
    cpu::Cpu,
    kernel::{Process, ResumePoint},
    winceapi::SuspendedSession,
    SessionSnapshot,
};
use std::{sync::atomic::Ordering, time::Instant};

pub fn on_checkpoint(
    host: &mut impl Host,
    cpu: &mut dyn Cpu,
    process: &mut Process,
    point: ResumePoint,
) {
    if host.snapshots().synchronous_launch || process.state.suspended_process_launch.is_some() {
        wait_for_child(host, cpu, process, point);
    } else {
        capture(host, cpu, process, point, None);
    }
}

pub fn capture(
    host: &mut impl Host,
    cpu: &mut dyn Cpu,
    process: &mut Process,
    point: ResumePoint,
    suspended: Option<&mut Option<SuspendedSession>>,
) {
    let pid = host.pid();
    let control = host.control();
    let context = host.launch_context();
    let runtime = host.snapshots();
    let replies = Replies::take(&mut runtime.requests);
    let started = Instant::now();
    // Decide once. A device callback must never wait for peers while holding
    // the execution gate they need to reach their own checkpoint.
    let device = runtime.domain.requested(pid);
    let result = (|| {
        let launch = context.as_ref().ok_or("missing snapshot launch context")?;
        let path = pocket_library::snapshot_slot::path_for(&launch.library, &launch.game);
        let mut snapshot = if device {
            let Some(snapshot) = capture_device(runtime, cpu, process, point, suspended, &control)?
            else {
                return Ok(None);
            };
            snapshot
        } else {
            let gate = process.state.object_handles.execution_gate();
            let _guard = gate.lock().unwrap_or_else(|error| error.into_inner());
            SessionSnapshot::capture(cpu, process, point).map_err(|error| format!("{error:#}"))?
        };
        snapshot.set_environment(crate::compatibility::environment(
            launch,
            crate::compatibility::Engine::Arm,
        ));
        Ok::<_, String>(Some((path, snapshot)))
    })();
    match result {
        Ok(Some((path, snapshot))) => {
            log::debug!("Snapshot capture took {:?}", started.elapsed());
            write_checkpoint(path, Archive::Native(snapshot), replies);
        }
        // Only the elected owner writes the archive. A new local request
        // during someone else's capture must not silently lose its sender.
        Ok(None) => replies.finish(Err("another checkpoint is still in progress".into())),
        Err(error) => replies.finish(Err(error)),
    }
}

fn capture_device(
    runtime: &ProcessSnapshots,
    cpu: &mut dyn Cpu,
    process: &mut Process,
    point: ResumePoint,
    suspended: Option<&mut Option<SuspendedSession>>,
    control: &crate::Control,
) -> Result<Option<SessionSnapshot>, String> {
    process.state.publish_handles();
    let participant = runtime
        .participant
        .as_ref()
        .ok_or("missing checkpoint participant")?;
    let captured = participant.capture_with_role(|at, leader| {
        let mut capture = || {
            SessionSnapshot::capture_device_process(cpu, process, point, leader, at)
                .map_err(|error| format!("{error:#}"))
        };
        match suspended {
            Some(slot) => SuspendedSession::with_current_at(slot, at.host, capture),
            None => capture(),
        }
    })?;
    captured
        .map(|parts| {
            SessionSnapshot::assemble_device(parts, control.foreground.load(Ordering::Acquire))
                .map_err(|error| format!("{error:#}"))
        })
        .transpose()
}
