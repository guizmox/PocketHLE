//! The parent must receive one reply even when loading exits early.
use super::{Failure, Frontend, GuestProgram, LaunchError, NativeLaunch};
use pocket_core::{kernel::handles::HandleTable, Emulator};
use pocket_library::LaunchOrigin;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc::Sender,
};
use std::time::Duration;

pub struct ProcessStartup {
    ack: Option<Sender<Result<(), u32>>>,
    table: HandleTable,
    command_line: String,
    error: u32,
}

impl ProcessStartup {
    pub fn new(
        table: HandleTable,
        command_line: String,
        ack: Option<Sender<Result<(), u32>>>,
    ) -> Self {
        Self {
            table,
            command_line,
            ack,
            error: 193,
        }
    }

    pub fn error_mut(&mut self) -> &mut u32 {
        &mut self.error
    }

    pub(super) fn ready(&mut self, stop: &AtomicBool) -> bool {
        if let Some(reply) = self.ack.take() {
            let _ = reply.send(Ok(()));
        }
        // The parent publishes PROCESS_INFORMATION before releasing the child.
        while !self.table.start_allowed() && !stop.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(1));
        }
        !stop.load(Ordering::Acquire)
    }
}

impl Drop for ProcessStartup {
    fn drop(&mut self) {
        if let Some(reply) = self.ack.take() {
            let _ = reply.send(Err(self.error));
        }
    }
}

impl NativeLaunch<'_> {
    pub fn prepare_guest(
        &self,
        emu: &mut Emulator,
        program: &GuestProgram<'_>,
        startup: Option<&mut ProcessStartup>,
        stop: &AtomicBool,
        lines: &mut Vec<String>,
    ) -> Result<u32, LaunchError> {
        let origin = if startup.is_some() {
            LaunchOrigin::Child
        } else {
            LaunchOrigin::Library
        };
        self.mount_guest(emu, program, origin, lines);
        let process = emu
            .process_mut()
            .ok_or_else(|| LaunchError::new(Failure::Image, "No loaded guest process"))?;
        process.state.process_launch_enabled = true;
        let pid = process.state.object_handles.process_id();
        if let Some(child) = startup {
            emu.set_startup_command_line(&child.command_line)
                .map_err(|error| {
                    let message = match program.frontend {
                        Frontend::Desktop => format!("command line failed: {error:#}"),
                        Frontend::Android => {
                            format!("Cannot initialize child command line: {error:#}")
                        }
                    };
                    LaunchError::new(Failure::CommandLine, message)
                })?;
            if !child.ready(stop) {
                if let Some(process) = emu.process_mut() {
                    process.state.should_stop = true;
                }
            }
        }
        Ok(pid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{channel, TryRecvError};

    #[test]
    fn early_return_publishes_invalid_image_once() {
        let (tx, rx) = channel();
        drop(ProcessStartup::new(
            HandleTable::default(),
            String::new(),
            Some(tx),
        ));
        assert_eq!(rx.try_recv(), Ok(Err(193)));
        assert_eq!(rx.try_recv(), Err(TryRecvError::Disconnected));
    }

    #[test]
    fn argument_failure_replies_to_parent_and_preserves_frontend_diagnostics() {
        for (frontend, expected) in [
            (Frontend::Desktop, "loaded\narguments"),
            (Frontend::Android, "arguments"),
        ] {
            let (tx, rx) = channel();
            let mut child = ProcessStartup::new(HandleTable::default(), String::new(), Some(tx));
            let (summary, status) = LaunchError::new(Failure::CommandLine, "arguments").report(
                frontend,
                vec!["loaded".into()],
                Some(child.error_mut()),
            );
            drop(child);
            assert_eq!(status, 0xc0000017);
            assert_eq!(summary, expected);
            assert_eq!(rx.try_recv(), Ok(Err(8)));
        }
    }

    #[test]
    fn cancellation_while_held_never_sends_a_second_reply() {
        for cancelled in [false, true] {
            let (tx, rx) = channel();
            let table = HandleTable::default();
            table.hold_start();
            if !cancelled {
                table.allow_start();
            }
            let mut child = ProcessStartup::new(table, String::new(), Some(tx));
            assert_eq!(child.ready(&AtomicBool::new(cancelled)), !cancelled);
            assert_eq!(rx.try_recv(), Ok(Ok(())));
            drop(child);
            assert_eq!(rx.try_recv(), Err(TryRecvError::Disconnected));
        }
    }
}
