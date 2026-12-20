//! One local partner per running image. File commands run off both UI and CPU threads.
use super::{store::Action, Client, Device};
use anyhow::{ensure, Result};
use std::{
    fs::{File, OpenOptions},
    io::{Read, Write},
    path::PathBuf,
    sync::{mpsc, Arc, Mutex},
    thread,
};

const LIMIT: usize = 16 * 1024 * 1024;
pub enum Command {
    Enable,
    Disable,
    Import(PathBuf),
    Export(PathBuf),
    Sync,
    SyncDeletions,
    Remove(PathBuf),
    Send(PathBuf, String),
    Receive(PathBuf, String),
}

impl Command {
    fn run(self, device: &Device, client: &mut Option<Client>) -> Result<String> {
        match self {
            Self::Enable => {
                if !client.as_ref().is_some_and(Client::connected) {
                    *client = Some(device.clone().connect()?);
                }
                if device.restored && device.library.is_some() {
                    return Ok("Connected after restore. Sync now to merge saved device records with the current library.".into());
                }
                if device.library.is_some() {
                    device.exchange(Action::Sync, client.as_mut())
                } else {
                    Ok("RAPI file channel ready".into())
                }
            }
            Self::Import(path) => device.exchange(Action::Import(&path), client.as_mut()),
            Self::Export(path) => device.exchange(Action::Export(&path), None),
            Self::SyncDeletions => device.exchange(Action::SyncDeletions, client.as_mut()),
            Self::Remove(path) => device.exchange(Action::Remove(&path), None),
            Self::Sync => device.exchange(Action::Sync, client.as_mut()),
            Self::Disable => {
                *client = None;
                Ok("Disconnected".into())
            }
            op => {
                let connection = client
                    .as_mut()
                    .filter(|c| c.connected())
                    .ok_or_else(|| anyhow::anyhow!("Enable ActiveSync first"))?;
                let count = match op {
                    Self::Send(local, remote) => {
                        let file = File::open(local)?;
                        ensure!(file.metadata()?.is_file(), "Select a regular file");
                        let mut bytes = Vec::new();
                        file.take(LIMIT as u64 + 1).read_to_end(&mut bytes)?;
                        ensure!(bytes.len() <= LIMIT, "File exceeds 16 MiB");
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

#[derive(Debug, Default, Clone)]
pub struct Dock(Arc<Mutex<Option<Session>>>);
#[derive(Debug)]
struct Session {
    tx: mpsc::SyncSender<Command>,
    status: Arc<Mutex<Status>>,
    worker: thread::JoinHandle<()>,
}
#[derive(Debug, Default)]
struct Status {
    busy: bool,
    connected: bool,
    message: String,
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

impl Dock {
    pub fn attach(&self, device: Device) -> std::io::Result<Attachment> {
        let mut slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_some() {
            return Err(std::io::ErrorKind::AlreadyExists.into());
        }
        let (tx, rx) = mpsc::sync_channel::<Command>(1);
        let status = Arc::new(Mutex::new(Status {
            message: "Disconnected".into(),
            ..Default::default()
        }));
        let shared = status.clone();
        let worker = thread::Builder::new()
            .name("ActiveSync".into())
            .spawn(move || {
                let mut device = device;
                let mut client = None;
                for command in rx {
                    let merge = matches!(command, Command::Sync | Command::SyncDeletions);
                    let result = command.run(&device, &mut client);
                    if merge && result.is_ok() {
                        device.restored = false;
                    }
                    if client.as_ref().is_some_and(|c| !c.connected()) {
                        client = None;
                    }
                    let mut state = shared.lock().unwrap_or_else(|e| e.into_inner());
                    state.busy = false;
                    state.connected = client.is_some();
                    state.message = result.unwrap_or_else(|e| format!("Transfer error: {e:#}"));
                }
            })?;
        *slot = Some(Session { tx, status, worker });
        Ok(Attachment(self.clone()))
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
        let slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let Some(session) = slot.as_ref() else {
            return "Start a Windows CE image or GTShell first.".into();
        };
        let mut status = session.status.lock().unwrap_or_else(|e| e.into_inner());
        if session.worker.is_finished() {
            return "Service stopped".into();
        }
        if !status.busy {
            if let Some(cmd) = command {
                if session.tx.try_send(cmd).is_err() {
                    return "Service unavailable".into();
                }
                status.busy = true;
            }
        }
        if status.busy {
            "Working…".into()
        } else {
            status.message.clone()
        }
    }
}
