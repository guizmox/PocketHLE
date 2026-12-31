//! The parent must receive one reply even when loading exits early.
use super::{Failure, Frontend, GuestProgram, LaunchError, NativeLaunch};
use pocket_core::{
    kernel::{handles::HandleTable, vfs::Vfs},
    Emulator,
};
use pocket_library::{gpu_profile::GpuCompatibilityProfile, LaunchOrigin};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc::Sender,
};
use std::time::Duration;
use std::{fs, io};

pub struct ProcessStartup {
    /// Only concurrent launches defer ownership until the first display.
    pub(super) foreground_parent: Option<u32>,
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
            foreground_parent: None,
            table,
            command_line,
            ack,
            error: 193,
        }
    }

    pub fn error_mut(&mut self) -> &mut u32 {
        &mut self.error
    }

    /// Install the one-shot foreground claim before running the first slice.
    pub fn prepare_display(&self, state: &mut pocket_core::kernel::KernelState) {
        state.display_sync.pending_foreground_parent = self.foreground_parent;
    }

    /// Acknowledge loading, then wait for the parent to publish guest handles.
    pub fn ready(&mut self, stop: &AtomicBool) -> bool {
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
    /// Some launchers check for the accelerator by opening its video codec.
    /// Mount the empty probe last, below real DLLs, outside the shared object
    /// store. Keep the backing file stable so snapshots can reopen its handle.
    fn mount_gpu_probe(&self, vfs: &mut Vfs) -> io::Result<()> {
        if self.gizmondo
            || self.game.is_windows_ce()
            || self.driver() != Some(GpuCompatibilityProfile::Intel2700g)
        {
            return Ok(());
        }
        const PROBE: &str = "wmv9decoder2700G.dll";
        let directory = self.root.join(".pockethle-intel2700g");
        fs::create_dir_all(&directory)?;
        if !directory.symlink_metadata()?.is_dir() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        match fs::File::create_new(directory.join(PROBE)) {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        // Never project unrelated host entries into \Windows.
        for entry in fs::read_dir(&directory)? {
            let entry = entry?;
            if entry.file_name() != PROBE
                || !entry.file_type()?.is_file()
                || entry.metadata()?.len() != 0
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Unexpected Intel probe directory contents",
                ));
            }
        }
        vfs.mount_read_only_filesystem(r"\Windows\", directory);
        Ok(())
    }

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
        self.mount_gpu_probe(&mut process.state.vfs)
            .map_err(|error| {
                LaunchError::new(
                    Failure::Storage,
                    format!("Cannot mount Intel 2700G probe: {error}"),
                )
            })?;
        process.state.launches.enable();
        let pid = process.state.object_handles.process_id();
        if let Some(child) = startup {
            child.prepare_display(&mut process.state);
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

    use super::super::{tests::game, PocketPcProfile};
    use pocket_library::{GamePlatform, LauncherConfig};

    const PROBE: &str = r"\Windows\WMV9DECODER2700G.DLL";

    #[test]
    fn gpu_probe_follows_the_effective_driver_across_launches_and_snapshots() {
        let root = tempfile::tempdir().unwrap();
        let config = LauncherConfig::default();
        let windows = root.path().join("object-store-pocketpc/Windows");
        fs::create_dir_all(&windows).unwrap();
        let launch = |platform, profile, manual| {
            let mut game = game(platform);
            game.settings.pocketpc_profile = profile;
            game.settings.gpu_compatibility_profile = manual;
            let mut vfs = Vfs::new();
            vfs.mount_filesystem(r"\Windows\", &windows);
            NativeLaunch::new(&game, root.path(), &config, None)
                .mount_gpu_probe(&mut vfs)
                .unwrap();
            vfs
        };
        use GamePlatform::*;
        use GpuCompatibilityProfile::{Generic, Intel2700g};
        let mut axim = launch(PocketPc, PocketPcProfile::AXIM, Generic);
        let handle = axim.open_file(PROBE, 1, 3, 3, false, 0).unwrap().handle;
        let snapshot = axim.capture_file_snapshot().unwrap();
        let mut restored = launch(PocketPc, PocketPcProfile::AXIM, Generic);
        restored.restore_file_snapshot(snapshot).unwrap();
        assert_eq!(restored.size(handle), Some(0));
        assert_eq!(windows.read_dir().unwrap().count(), 0);

        for (platform, profile, driver, expected) in [
            (PocketPc, PocketPcProfile::UNICORN, Generic, false),
            (PocketPc, PocketPcProfile::UNICORN, Intel2700g, true),
            (PocketPc, PocketPcProfile::XDA_FLAME, Intel2700g, false),
            (PocketPc, PocketPcProfile::PXA270_624, Intel2700g, false),
            (WindowsCe, PocketPcProfile::UNICORN, Intel2700g, false),
            (Gizmondo, PocketPcProfile::UNICORN, Intel2700g, false),
        ] {
            let mut vfs = launch(platform, profile, driver);
            assert_eq!(vfs.open_file(PROBE, 1, 3, 3, false, 0).is_ok(), expected);
            assert_eq!(
                vfs.list_dir(r"\Windows").unwrap().len(),
                usize::from(expected)
            );
        }

        let original = windows.join("wmv9decoder2700g.DLL");
        fs::write(&original, b"original").unwrap();
        for profile in [PocketPcProfile::AXIM, PocketPcProfile::XDA_FLAME] {
            let mut vfs = launch(PocketPc, profile, Generic);
            assert_eq!(vfs.read_file_bytes(PROBE, 100).unwrap(), b"original");
        }
        assert_eq!(fs::read(original).unwrap(), b"original");
    }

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
