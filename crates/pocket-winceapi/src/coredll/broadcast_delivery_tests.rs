use super::tests::{dummy_thunk, fresh_kernel};
use super::*;
use pocket_cpu::stub::StubCpu;

#[test]
fn null_window_posts_to_calling_worker_and_enforces_its_queue_limit() {
    let mut kernel = fresh_kernel();
    kernel.threads.push(pocket_kernel::GuestThread::new(
        0x10300, 0, 0x9000, 0x1000, 0x10600, 0, 0xdead7c00, [0; 17],
    ));
    kernel.current_thread = 1;
    assert!(enqueue_window_message(&mut kernel, 0, 0, 7, 9));
    assert!(kernel.posted_messages.is_empty());
    assert_eq!(kernel.threads[0].messages.pop_front(), Some((0, 7, 9)));
    for _ in 0..256 {
        assert!(enqueue_window_message(&mut kernel, 0, 0x400, 1, 2));
    }
    assert!(!enqueue_window_message(&mut kernel, 0, 0x401, 3, 4));
    assert_eq!(kernel.threads[0].messages.len(), 256);
    kernel.current_thread = 0;
    assert!(enqueue_window_message(&mut kernel, 0, 0x402, 5, 6));
    assert_eq!(kernel.posted_messages.pop_front(), Some((0, 0x402, 5, 6)));
}
#[test]
fn posted_broadcast_reaches_each_top_level_window_on_its_own_thread() {
    let mut kernel = fresh_kernel();
    kernel.pending_startup.clear();
    kernel.pending_create = None;
    for (window, thread, style) in [
        (0x101, 0, 0),
        (0x102, 1, 0x80000000),
        (0x103, 0, 0x40000000),
    ] {
        kernel.window_procs.insert(window, 0x2000 + window);
        kernel.window_styles.insert(window, (style, 0));
        kernel.window_threads.insert(window, thread);
    }
    assert!(enqueue_window_message(&mut kernel, 0xffff, 0xc123, 7, 9));
    assert_eq!(kernel.posted_messages.len(), 2);
    let mut cpu = StubCpu::new();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(take_posted_message(&mut ctx), Some((0x101, 0xc123, 7, 9)));
    assert_eq!(take_posted_message(&mut ctx), None);
    ctx.kernel.current_thread = 1;
    assert_eq!(take_posted_message(&mut ctx), Some((0x102, 0xc123, 7, 9)));
    assert_eq!(take_posted_message(&mut ctx), None);
}

#[test]
fn broadcast_never_dispatches_the_pseudo_handle_or_partially_fills_the_queue() {
    let mut kernel = fresh_kernel();
    kernel.window_procs.insert(0x101, 0x2000);
    kernel.window_procs.insert(0x102, 0x3000);
    kernel
        .posted_messages
        .extend(std::iter::repeat((0, 1, 2, 3)).take(255));
    assert!(!enqueue_window_message(&mut kernel, 0xffff, 0xc123, 7, 9));
    assert_eq!(kernel.posted_messages.len(), 255);
    kernel.posted_messages.clear();
    kernel.window_procs.clear();
    kernel.wnd_proc = 0;
    assert!(enqueue_window_message(&mut kernel, 0xffff, 0xc123, 7, 9));
    assert!(kernel.posted_messages.is_empty());
}

#[test]
fn registered_broadcasts_cross_process_boundaries_within_one_device() {
    let mut parent = fresh_kernel();
    let mut child = fresh_kernel();
    let mut other = fresh_kernel();
    child.object_handles = parent.object_handles.new_child().unwrap().1;
    for kernel in [&mut parent, &mut child, &mut other] {
        for (window, style) in [(0x101, 0), (0x102, 0x4000_0000)] {
            kernel.window_procs.insert(window, 0x2100);
            kernel.window_styles.insert(window, (style, 0));
            kernel.publish_broadcast_window(window);
        }
    }
    let msg = registered_window_message_id("Test progress");
    for value in [7, 42, u32::MAX] {
        assert!(enqueue_window_message(&mut child, 0xffff, msg, 3, value));
    }
    assert!(queued_message_ready(&parent, 0, 8, 0));
    assert!(!queued_message_ready(&other, 0, 8, 0));
    child.object_handles.mark_inactive();
    assert!(parent
        .object_handles
        .pump_broadcasts(&mut parent.posted_messages));
    assert_eq!(parent.posted_messages, child.posted_messages);
    assert_eq!(parent.posted_messages.len(), 3);
    assert_eq!(
        parent.posted_messages.back(),
        Some(&(0x101, msg, 3, u32::MAX))
    );
}

#[test]
fn registered_broadcasts_respect_capacity_and_window_retirement() {
    let mut receiver = fresh_kernel();
    let mut sender = fresh_kernel();
    sender.object_handles = receiver.object_handles.new_child().unwrap().1;
    receiver.window_procs.insert(0x101, 0x2100);
    receiver.publish_broadcast_window(0x101);
    let msg = registered_window_message_id("Test broadcast");
    for n in 0..256 {
        assert!(enqueue_window_message(&mut sender, 0xffff, msg, n, 0));
    }
    assert!(!enqueue_window_message(&mut sender, 0xffff, msg, 256, 0));
    receiver.discard_one_window_metadata(&0x101);
    assert!(receiver
        .object_handles
        .pump_broadcasts(&mut receiver.posted_messages));
    assert!(receiver.posted_messages.is_empty());
}
