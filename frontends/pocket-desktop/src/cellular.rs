//! Poll host WWAN on a worker. Guest queries only read the published snapshot.
use pocket_core::kernel::device_status::{self, Backend, Radio, Status};
use std::sync::{Arc, RwLock};
use std::time::Duration;
use std::time::Instant;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;

struct DesktopRadio {
    snapshot: RwLock<Option<(Status, Radio)>>,
    last_requested: RwLock<Instant>,
}

impl DesktopRadio {
    fn touch(&self) {
        if let Ok(mut requested) = self.last_requested.write() {
            *requested = Instant::now();
        }
    }
}

impl Backend for DesktopRadio {
    fn read(&self) -> Option<Status> {
        self.touch();
        self.snapshot
            .read()
            .ok()?
            .as_ref()
            .map(|(status, _)| *status)
    }

    fn radio(&self) -> Option<Radio> {
        self.touch();
        self.snapshot
            .read()
            .ok()?
            .as_ref()
            .map(|(_, radio)| radio.clone())
    }
}

pub struct Session(Arc<dyn Backend>);

impl Drop for Session {
    fn drop(&mut self) {
        device_status::remove_host(&self.0);
    }
}

pub fn install() -> Session {
    let backend = Arc::new(DesktopRadio {
        snapshot: RwLock::new(read()),
        last_requested: RwLock::new(Instant::now()),
    });
    let worker = Arc::downgrade(&backend);
    let task = std::thread::Builder::new()
        .name("wwan-status".into())
        .spawn(move || loop {
            std::thread::sleep(Duration::from_secs(2));
            let Some(backend) = worker.upgrade() else {
                break;
            };
            let active = backend
                .last_requested
                .read()
                .is_ok_and(|at| at.elapsed() < Duration::from_secs(6));
            if active {
                let sample = read();
                if let Ok(mut snapshot) = backend.snapshot.write() {
                    *snapshot = sample;
                }
            }
        });
    if let Err(error) = task {
        log::warn!("desktop WWAN refresh unavailable: {error}");
    }
    let backend: Arc<dyn Backend> = backend;
    device_status::install_host(backend.clone());
    Session(backend)
}

#[cfg(target_os = "linux")]
use linux::read;
#[cfg(windows)]
use windows::read;

#[cfg(not(any(windows, target_os = "linux")))]
fn read() -> Option<(Status, Radio)> {
    Some(no_modem())
}

fn no_modem() -> (Status, Radio) {
    (
        Status {
            airplane: Some(true),
            sim: 1,
            cellular: 3,
            ..Status::UNKNOWN
        },
        Radio::default(),
    )
}
