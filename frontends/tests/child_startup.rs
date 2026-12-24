//! Exercise the same parent/child contract through each frontend's native runner.
use super::{run_test_child, GameEntry, ProcessStartup};
use std::sync::mpsc::{channel, TryRecvError};

fn check_failed_launch(contents: Option<&[u8]>) {
    let dir = tempfile::tempdir().unwrap();
    let game: GameEntry = serde_json::from_value(serde_json::json!({
        "id": "probe",
        "display_name": "Startup probe",
        "source_cab": "probe.cab",
        "executable": "extracted/worker.exe"
    }))
    .unwrap();
    let root = dir.path();
    std::fs::create_dir_all(game.extracted_dir(root)).unwrap();
    if let Some(bytes) = contents {
        std::fs::write(game.executable_path(root), bytes).unwrap();
    }

    let (ack, replies) = channel();
    let startup = ProcessStartup {
        ack: Some(ack),
        table: Default::default(),
        command_line: String::new(),
        error: 193,
    };
    // A regression that accepts the image must not wait for a parent thread.
    startup.table.allow_start();
    let (summary, status) = run_test_child(root, &game, startup);
    assert!(summary.contains("load_pe failed"), "{summary}");
    // The guest exit status and the parent's Win32 error are separate contracts.
    assert_eq!(status, 0xc0000135);
    assert_eq!(replies.try_recv(), Ok(Err(193)));
    assert_eq!(replies.try_recv(), Err(TryRecvError::Disconnected));
}

#[test]
fn missing_child_reports_one_failure_to_the_parent() {
    check_failed_launch(None);
}

#[test]
fn truncated_child_reports_one_failure_to_the_parent() {
    check_failed_launch(Some(b"MZ"));
}
