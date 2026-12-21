//! One local partner per running image. File commands run off both UI and CPU threads.
use super::{store::Action, Client, Device};
use anyhow::{ensure, Result};
use std::{
    fs::{File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{mpsc, Arc, Mutex},
    thread,
};

const LIMIT: usize = 16 * 1024 * 1024;
/// Bound allocation before reading. A shortened or growing input must not be
/// interpreted as a complete import.
pub(super) fn read_local(path: &Path, limit: usize) -> Result<Vec<u8>> {
    ensure!(path.symlink_metadata()?.is_file(), "Select a regular file");
    let file = File::open(path)?;
    let meta = file.metadata()?;
    ensure!(meta.is_file(), "Select a regular file");
    ensure!(
        meta.len() <= limit as u64,
        "File exceeds {} MiB",
        limit / (1024 * 1024)
    );
    let size = meta.len() as usize;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(size + 1)?;
    file.take(size as u64 + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() == size, "File changed during transfer");
    Ok(bytes)
}

pub enum Command {
    Enable,
    Disable,
    Import(PathBuf),
    ImportVcards(String),
    Export(PathBuf),
    Sync,
    Send(PathBuf, String),
    Receive(PathBuf, String),
}

impl Device {
    fn initialize(&self, link: &mut Client, counts: &mut Counts) -> Result<String> {
        if self.library.is_none() || link.slots.is_none() {
            return Ok("RAPI file channel ready".into());
        }
        if self.restored {
            self.exchange(Action::Inspect, None, counts)?;
            return Ok("Connected after restore. Sync now to merge saved device records with the current library.".into());
        }
        self.exchange(Action::Sync, Some(link), counts)
    }
}

impl Command {
    fn run(
        self,
        device: &Device,
        client: &mut Option<Client>,
        counts: &mut Counts,
    ) -> Result<String> {
        match self {
            Self::Enable => {
                if let Some(link) = client.as_mut().filter(|link| link.connected()) {
                    return device.initialize(link, counts);
                }
                // Publish a new connection only after initialization succeeds.
                // Dropping the provisional client stops its RAPI worker on error.
                *client = None;
                let mut link = device.clone().connect()?;
                let message = device.initialize(&mut link, counts)?;
                *client = Some(link);
                Ok(message)
            }
            Self::Import(path) => device.exchange(Action::Import(&path), client.as_mut(), counts),
            Self::ImportVcards(cards) => {
                device.exchange(Action::ImportVcards(&cards), client.as_mut(), counts)
            }
            Self::Export(path) => device.exchange(Action::Export(&path), None, counts),
            Self::Sync => device.exchange(Action::Sync, client.as_mut(), counts),
            Self::Disable => {
                *client = None;
                Ok("Disconnected".into())
            }
            op => {
                let connection = client
                    .as_mut()
                    .filter(|c| c.connected())
                    .ok_or_else(|| anyhow::anyhow!("Enable ActSync first"))?;
                let count = match op {
                    Self::Send(local, remote) => {
                        let bytes = read_local(&local, LIMIT)?;
                        connection.create(&remote, &bytes)?;
                        bytes.len()
                    }
                    Self::Receive(local, remote) => {
                        let bytes = connection.read(&remote, LIMIT)?;
                        let mut file = OpenOptions::new()
                            .write(true)
                            .create_new(true)
                            .open(&local)?;
                        if let Err(e) = file.write_all(&bytes).and_then(|_| file.sync_all()) {
                            drop(file);
                            let _ = std::fs::remove_file(local);
                            return Err(e.into());
                        }
                        bytes.len()
                    }
                    _ => unreachable!(),
                };
                Ok(format!("Transferred {count} bytes"))
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default, serde::Serialize)]
pub struct Counts {
    /// Contacts, appointments, tasks, Inbox messages. None means unread.
    pub local: Option<[usize; 4]>,
    pub remote: [Option<usize>; 4],
    /// Last clean, persisted exchange, in milliseconds since the Unix epoch.
    pub last_sync_ms: Option<u64>,
}

#[derive(Default, Clone)]
pub struct Dock(Arc<Mutex<Option<Session>>>);
impl std::fmt::Debug for Dock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Dock")
    }
}
struct Session {
    device: Device,
    tx: mpsc::SyncSender<Command>,
    status: Arc<Mutex<Status>>,
    worker: thread::JoinHandle<()>,
}
#[derive(Debug, Default, Clone, serde::Serialize)]
pub struct Status {
    pub busy: bool,
    pub connected: bool,
    pub message: String,
    pub profile: Option<String>,
    pub partner: Option<u32>,
    pub counts: Counts,
}
pub struct Attachment(Dock);
impl Drop for Attachment {
    fn drop(&mut self) {
        let session = self.0 .0.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(session) = session {
            drop(session.tx);
            let _ = session.worker.join();
        }
    }
}

#[derive(Default)]
struct ContactWatch {
    generation: u64,
    checked: Option<std::time::Instant>,
}

impl ContactWatch {
    fn refresh(&mut self, device: &Device, counts: &mut Counts) {
        let generation = pocket_kernel::cedb::ContactStore::commit_generation();
        // Also pick up edits made outside this process, without decoding an
        // unchanged database on every poll. Failed reads retry on the next tick.
        if self.generation == generation
            && counts.remote[0].is_some()
            && self
                .checked
                .is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(15))
        {
            return;
        }
        match device.contact_count() {
            Ok(count) => {
                self.generation = generation;
                self.checked = Some(std::time::Instant::now());
                counts.remote[0] = count;
            }
            Err(error) => {
                if self.checked.take().is_some() {
                    log::warn!("Cannot refresh device contacts: {error:#}");
                }
                counts.remote[0] = None;
            }
        }
    }
}

impl Dock {
    pub fn attach(&self, device: Device) -> std::io::Result<Attachment> {
        let mut slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_some() {
            return Err(std::io::ErrorKind::AlreadyExists.into());
        }
        let (tx, rx) = mpsc::sync_channel::<Command>(1);
        let status = Arc::new(Mutex::new(Status {
            profile: device.library.as_ref().map(|(_, id)| id.clone()),
            message: "Disconnected".into(),
            ..Default::default()
        }));
        let shared = status.clone();
        let browser = device.clone();
        let worker = thread::Builder::new()
            .name("ActSync".into())
            .spawn(move || {
                let mut device = device;
                let mut client: Option<Client> = None;
                let mut counts = Counts::default();
                let mut watch = ContactWatch::default();
                if device.library.is_some() {
                    let result = device.exchange(Action::Inspect, None, &mut counts);
                    let mut state = shared.lock().unwrap_or_else(|e| e.into_inner());
                    state.counts = counts;
                    if let Err(e) = result {
                        state.message = format!("Cannot read ActSync counts: {e:#}");
                    }
                }
                loop {
                    let command = match rx.recv_timeout(std::time::Duration::from_secs(1)) {
                        Ok(command) => command,
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            if device.library.is_some() && device.contacts.is_some() {
                                watch.refresh(&device, &mut counts);
                            }
                            let mut state = shared.lock().unwrap_or_else(|e| e.into_inner());
                            state.counts = counts;
                            let Some(link) = client.as_ref() else {
                                continue;
                            };
                            if !link.connected() {
                                client = None;
                                state.connected = false;
                                state.partner = None;
                                state.message = "Device disconnected".into();
                                continue;
                            }
                            if state.busy || !link.ui.take_request() {
                                continue;
                            }
                            state.busy = true;
                            Command::Sync
                        }
                    };
                    let merge = matches!(command, Command::Sync);
                    let result = command.run(&device, &mut client, &mut counts);
                    if result.is_err() && device.library.is_some() {
                        // A previous collection may already have committed.
                        counts = Counts::default();
                        if let Err(error) = device.exchange(Action::Inspect, None, &mut counts) {
                            log::warn!("Cannot refresh ActSync counts: {error:#}");
                        }
                    }
                    if merge && result.is_ok() {
                        device.restored = false;
                    }
                    if client.as_ref().is_some_and(|c| !c.connected()) {
                        client = None;
                    }
                    let mut state = shared.lock().unwrap_or_else(|e| e.into_inner());
                    state.busy = false;
                    state.connected = client.is_some();
                    state.counts = counts;
                    state.partner = client.as_ref().and_then(|c| c.bound);
                    state.message = result.unwrap_or_else(|e| format!("Transfer error: {e:#}"));
                }
            })?;
        *slot = Some(Session {
            device: browser,
            tx,
            status,
            worker,
        });
        Ok(Attachment(self.clone()))
    }
    pub fn status(&self) -> Status {
        let slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
        match slot.as_ref() {
            Some(s) if !s.worker.is_finished() => {
                s.status.lock().unwrap_or_else(|e| e.into_inner()).clone()
            }
            _ => Status::default(),
        }
    }

    /// Browse the same merged namespace as the ARM file server, never a host path.
    pub fn list(&self, path: &str) -> Result<Vec<(String, u64, bool)>> {
        let device = {
            let slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
            let s = slot.as_ref().ok_or_else(|| anyhow::anyhow!("No session"))?;
            ensure!(
                !s.worker.is_finished()
                    && s.status.lock().unwrap_or_else(|e| e.into_inner()).connected,
                "Disconnected"
            );
            s.device.clone()
        };
        let path = path.replace('/', r"\");
        ensure!(
            path.starts_with('\\')
                && !path.contains([':', '\0'])
                && !path.split('\\').any(|p| matches!(p, "." | "..")),
            "Invalid folder"
        );
        let mut vfs = pocket_kernel::vfs::Vfs::default();
        vfs.inherit_namespace(&device.mounts);
        vfs.attach_shared_context(device.shared);
        let mut rows = vfs
            .list_dir(&path)
            .ok_or_else(|| anyhow::anyhow!("Cannot read folder"))?;
        rows.retain(|(n, _, _)| {
            !matches!(n.as_str(), "" | "." | "..") && !n.contains(['/', '\\', ':', '\0'])
        });
        rows.sort_by_key(|row| !row.2);
        Ok(rows)
    }
    pub fn active(&self) -> bool {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|s| {
                let status = s.status.lock().unwrap_or_else(|e| e.into_inner());
                status.busy || status.connected
            })
    }
    pub fn update(&self, command: Option<Command>) -> String {
        self.submit(None, command)
    }

    /// Check the dialog's target under the same lock used to enqueue the command.
    pub fn update_for_profile(&self, profile: &str, command: Command) -> String {
        self.submit(Some(profile), Some(command))
    }

    fn submit(&self, profile: Option<&str>, command: Option<Command>) -> String {
        let slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let Some(session) = slot.as_ref() else {
            return "Start a Windows CE image or GTShell first.".into();
        };
        let mut status = session.status.lock().unwrap_or_else(|e| e.into_inner());
        if session.worker.is_finished() {
            return "Service stopped".into();
        }
        if profile.is_some() && profile != status.profile.as_deref() {
            return "ActSync image changed. Try again.".into();
        }
        if let Some(cmd) = command {
            if status.busy {
                return "ActSync busy. Try again.".into();
            }
            if session.tx.try_send(cmd).is_err() {
                return "Service unavailable".into();
            }
            status.busy = true;
        }
        if status.busy {
            "Working…".into()
        } else {
            status.message.clone()
        }
    }
}
