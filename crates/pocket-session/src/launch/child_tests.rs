use super::*;
use pocket_core::kernel::{test_support::fresh_kernel, EventObject};
use std::sync::atomic::AtomicBool;

fn request(state: &mut KernelState) -> (ProcessLaunch, HandleTable) {
    let (process_handle, table) = state.object_handles.new_child().unwrap();
    let thread_handle = process_handle + 1;
    for handle in [process_handle, thread_handle] {
        state.events.insert(
            handle,
            EventObject {
                manual_reset: true,
                signalled: false,
            },
        );
    }
    state.child_processes.insert(
        process_handle,
        pocket_core::kernel::ChildProcess {
            thread_handle,
            process_handle_closed: false,
            thread_handle_closed: false,
            exit_code: None,
        },
    );
    (
        ProcessLaunch {
            concurrent: true,
            command_line: "worker".into(),
            creation_flags: 0,
            call_key: Some((0, 1, 2)),
            executable: "worker.exe".into(),
            guest_path: r"\worker.exe".into(),
            process_handle,
            thread_handle,
        },
        table,
    )
}

#[test]
fn scheduled_launch_releases_child_but_create_process_waits_for_guest_commit() {
    let mut state = fresh_kernel();
    let (mut req, table) = request(&mut state);
    table.hold_start();
    publish_launch(&mut state, &req, Ok(req.process_handle));
    assert!(!table.start_allowed());
    assert_eq!(
        state.launches.take_reply(&req.call_key.unwrap()),
        Some(Ok(req.process_handle))
    );
    req.call_key = None;
    publish_launch(&mut state, &req, Ok(req.process_handle));
    assert!(table.start_allowed());
    assert!(state.launches.replies().is_empty());
}

#[test]
fn timeout_and_disconnect_cancel_a_held_worker() {
    for disconnected in [false, true] {
        let (_, table) = HandleTable::default().new_child().unwrap();
        table.hold_start();
        let (tx, rx) = mpsc::channel();
        if disconnected {
            drop(tx);
        }
        assert_eq!(wait_ready(&table, rx, Duration::ZERO), Err(1460));
        assert!(table.start_allowed());
        assert_eq!(table.take_process_termination(), Some(0xc0000001));
    }
}

#[test]
fn explicit_loader_failure_is_not_a_timeout() {
    let (_, table) = HandleTable::default().new_child().unwrap();
    let (tx, rx) = mpsc::channel();
    tx.send(Err(193)).unwrap();
    assert_eq!(wait_ready(&table, rx, Duration::ZERO), Err(193));
    assert_eq!(table.take_process_termination(), None);
}

#[test]
fn completion_preserves_primary_thread_status_and_newer_foreground() {
    for clock in [Clock::Inherit, Clock::Host] {
        let mut parent = HandleTable::default();
        let (_, table) = parent.new_child().unwrap();
        let (_, sibling) = parent.new_child().unwrap();
        let pid = table.process_id();
        let foreground = Arc::new(AtomicU32::new(sibling.process_id()));
        table.set_exit(Some(0), 11);
        table.defer_process_exit();
        let job = spawn_job(
            table.clone(),
            parent.process_id(),
            foreground.clone(),
            clock,
            || ((), 42),
        )
        .unwrap();
        assert_eq!(job.thread.join().unwrap().1, 42);
        assert_eq!(table.exit_code(pid, None), Some(42));
        assert_eq!(table.exit_code(pid, Some(0)), Some(11));
        assert!(!table.is_active(pid));
        assert_eq!(foreground.load(Ordering::Acquire), sibling.process_id());
    }
}

#[test]
fn child_returns_focus_to_surviving_parent_and_publishes_thread_exit() {
    let mut parent = HandleTable::default();
    let (_, table) = parent.new_child().unwrap();
    let pid = table.process_id();
    let foreground = Arc::new(AtomicU32::new(pid));
    let job = spawn_job(
        table.clone(),
        parent.process_id(),
        foreground.clone(),
        Clock::Inherit,
        || ((), 7),
    )
    .unwrap();
    job.thread.join().unwrap();
    assert_eq!(table.exit_code(pid, Some(0)), Some(7));
    assert_eq!(foreground.load(Ordering::Acquire), parent.process_id());
}

#[test]
fn inline_failure_signals_both_handles_and_updates_parent() {
    let mut state = fresh_kernel();
    let (req, table) = request(&mut state);
    finish_inline(&mut state, &req, INVALID_IMAGE);
    assert_eq!(
        state.child_processes[&req.process_handle].exit_code,
        Some(INVALID_IMAGE)
    );
    for handle in [req.process_handle, req.thread_handle] {
        assert!(state.events.get(&handle).unwrap().signalled);
    }
    assert!(!table.is_active(table.process_id()));
}

#[derive(Default)]
struct Host {
    jobs: Vec<ChildJob<((), u32)>>,
    resets: usize,
}

impl ChildHost for Host {
    type Context = ();
    type Output = ();
    const FRONTEND: Frontend = Frontend::Desktop;
    fn prepare_child(&self, _: &ProcessLaunch) -> Result<((), GameEntry), String> {
        Ok((
            (),
            crate::launch::tests::game(pocket_library::GamePlatform::PocketPc),
        ))
    }
    fn new_child_hook(&self) -> Self {
        Self::default()
    }
    fn run_child(&mut self, _: (), child: ChildProcess) -> ((), u32) {
        let mut startup = child.startup.unwrap();
        assert_eq!(startup.foreground_parent, Some(1));
        assert!(startup.ready(&AtomicBool::new(false)));
        ((), 9)
    }
    fn track_child(&mut self, job: ChildJob<((), u32)>) {
        self.jobs.push(job);
    }
    fn resume_parent(&mut self, _: &Self, _: (), _: u32) {
        panic!("unexpected inline launch")
    }
    fn reset_child_input(&mut self) {
        self.resets += 1;
    }
}

#[test]
fn scheduled_worker_is_tracked_before_release_and_joined() {
    let mut state = fresh_kernel();
    let (mut req, table) = request(&mut state);
    req.call_key = None;
    table.hold_start();
    let mut host = Host::default();
    let parent = state.object_handles.process_id();
    let foreground = Arc::new(AtomicU32::new(parent));
    dispatch(&mut host, &mut state, req, parent, foreground.clone());
    assert_eq!(host.jobs.len(), 1);
    assert_eq!(host.resets, 0);
    assert!(table.start_allowed());
    assert!(!pocket_core::child_jobs::finish(
        &mut host.jobs,
        &AtomicBool::new(false)
    ));
    assert_eq!(table.exit_code(table.process_id(), None), Some(9));
    assert_eq!(foreground.load(Ordering::Acquire), parent);
}

#[test]
fn invalid_handle_returns_access_denied_without_starting_worker() {
    let mut state = fresh_kernel();
    let (mut req, _) = request(&mut state);
    req.process_handle = 0;
    let key = req.call_key.unwrap();
    let mut host = Host::default();
    dispatch(&mut host, &mut state, req, 1, Arc::new(AtomicU32::new(1)));
    assert_eq!(state.launches.replies()[&key], Err(5));
    assert!(host.jobs.is_empty());
    assert_eq!(host.resets, 0);
}

#[test]
fn idle_poll_preserves_previous_launch_flags() {
    let mut state = fresh_kernel();
    for initial in [false, true] {
        let mut launched = initial;
        let mut deferred = initial;
        assert!(take_pending(&mut state, &mut launched, Some(&mut deferred)).is_none());
        assert_eq!((launched, deferred), (initial, initial));
    }
}

#[test]
fn synchronous_checkpoint_preserves_the_request_until_consumed() {
    let mut state = fresh_kernel();
    let (mut req, _) = request(&mut state);
    req.concurrent = false;
    let handle = req.process_handle;
    state.launches.enqueue(req).unwrap();
    let (mut launched, mut deferred) = (false, false);
    assert!(take_pending(&mut state, &mut launched, Some(&mut deferred)).is_none());
    assert!(launched && deferred);
    let saved = state.take_process_launch().unwrap();
    assert_eq!(saved.process_handle, handle);
    assert_eq!(saved.command_line, "worker");
    assert_eq!(saved.call_key, Some((0, 1, 2)));
    assert!(state.take_process_launch().is_none());
}

#[test]
fn concurrent_requests_and_inline_fallback_are_dispatched_once() {
    for concurrent in [false, true] {
        let mut state = fresh_kernel();
        let (mut req, _) = request(&mut state);
        req.concurrent = concurrent;
        state.launches.enqueue(req).unwrap();
        let (mut launched, mut deferred) = (false, false);
        let flag = concurrent.then_some(&mut deferred);
        let ready = take_pending(&mut state, &mut launched, flag).unwrap();
        assert_eq!(ready.concurrent, concurrent);
        assert!(launched && !deferred);
        assert!(state.take_process_launch().is_none());
    }
}

fn pending_child() -> KernelState {
    let mut parent = fresh_kernel();
    let (handle, _) = parent.object_handles.new_child().unwrap();
    let mut child = fresh_kernel();
    child
        .attach_handle_context(parent.child_handle_context(handle).unwrap())
        .unwrap();
    child.display_sync.pending_foreground_parent = Some(1);
    child
}

#[test]
fn first_visible_window_transfers_focus_and_releases_input_once() {
    let foreground = AtomicU32::new(1);
    let mut parent = fresh_kernel();
    let mut child = pending_child();
    let mut parent_display = DisplayClaim::default();
    let mut display = DisplayClaim::default();
    parent.pressed_keys[37] = true;
    assert!(!parent_display.update(&mut parent, 1, &foreground));
    child.framebuffer.set_backlight_level(14);
    child.framebuffer.mark_dirty();
    for (visible, rect) in [
        (false, (0, 0, 10, 10)),
        (true, (0, 0, 0, 10)),
        (true, (-20, 0, 10, 10)),
        (true, (i32::MAX, 0, 10, 10)),
    ] {
        child.window_rects.insert(5, rect);
        child.window_visibility.insert(5, visible);
        assert!(!display.update(&mut child, 2, &foreground));
        assert_eq!(foreground.load(Ordering::Acquire), 1);
        assert!(parent.pressed_keys[37]);
    }
    child.window_rects.insert(5, (-1, 0, 10, 10));
    assert!(!display.update(&mut child, 2, &foreground));
    assert_eq!(foreground.load(Ordering::Acquire), 2);
    assert!(parent_display.update(&mut parent, 1, &foreground));
    assert!(!parent.pressed_keys[37]);
    assert!(!parent_display.update(&mut parent, 1, &foreground));
    foreground.store(1, Ordering::Release);
    assert!(display.update(&mut child, 2, &foreground));
    assert!(!display.update(&mut child, 2, &foreground));
    assert_eq!(foreground.load(Ordering::Acquire), 1);
}

#[test]
fn first_graphics_output_can_claim_once_but_cannot_replace_a_sibling() {
    for direct in [true, false] {
        for owner in [1, 2, 3] {
            let foreground = AtomicU32::new(owner);
            let mut child = pending_child();
            let mut display = DisplayClaim::default();
            if direct {
                child.display_sync.count_direct_frame();
            } else {
                child.framebuffer.presentation_stats.record_present();
            }
            display.update(&mut child, 2, &foreground);
            assert_eq!(
                foreground.load(Ordering::Acquire),
                if owner == 1 { 2 } else { owner }
            );
            assert_eq!(child.display_sync.pending_foreground_parent, None);
            foreground.store(1, Ordering::Release);
            display.update(&mut child, 2, &foreground);
            assert_eq!(foreground.load(Ordering::Acquire), 1);
        }
    }
}

#[test]
fn restore_distinguishes_first_output_from_returned_focus() {
    let mut child = pending_child();
    let foreground = AtomicU32::new(1);
    for expected in [2, 1] {
        let saved = child.capture_snapshot().unwrap();
        let mut restored = fresh_kernel();
        saved.restore(&mut restored).unwrap();
        restored.framebuffer.presentation_stats.record_present();
        DisplayClaim::default().update(&mut restored, 2, &foreground);
        assert_eq!(foreground.load(Ordering::Acquire), expected);
        foreground.store(1, Ordering::Release);
        child = restored;
    }
}

#[test]
fn invalid_foreground_parent_fails_restore() {
    for pid in [0, 2, 3] {
        let mut child = pending_child();
        child.display_sync.pending_foreground_parent = Some(pid);
        let saved = child.capture_snapshot().unwrap();
        let error = saved.restore(&mut fresh_kernel()).err().unwrap();
        assert!(error.contains("foreground parent"), "{error}");
    }
}
