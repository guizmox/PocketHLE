//! Poll host WWAN on a worker. Guest queries only read the published snapshot.
use pocket_core::kernel::device_status::{self, Backend, Radio, Status};
use pocket_core::kernel::sms::{Message, Operation};
pub(crate) use sms::Prompts;
mod sms;
use std::sync::{Arc, RwLock};
use std::time::Duration;
use std::time::Instant;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;

struct DesktopRadio {
    snapshot: RwLock<Option<Sample>>,
    last_requested: RwLock<Instant>,
    prompts: Arc<Prompts>,
}

impl DesktopRadio {
    fn touch(&self) {
        if let Ok(mut requested) = self.last_requested.write() {
            *requested = Instant::now();
        }
    }
}

impl Backend for DesktopRadio {
    fn submit_sms(&self, message: Message) -> Option<Box<dyn Operation>> {
        self.touch();
        let snapshot = self.snapshot.read().ok()?;
        let sample = snapshot.as_ref()?;
        let status = sample.status;
        if status.airplane == Some(true) || status.cellular != 0 || status.sim != 5 {
            return None;
        }
        self.prompts.submit(message, sms_transport(sample)?)
    }

    fn read(&self) -> Option<Status> {
        self.touch();
        self.snapshot
            .read()
            .ok()?
            .as_ref()
            .map(|sample| sample.status)
    }

    fn radio(&self) -> Option<Radio> {
        self.touch();
        self.snapshot
            .read()
            .ok()?
            .as_ref()
            .map(|sample| sample.radio.clone())
    }
}

pub(crate) struct Session(Arc<dyn Backend>);

impl Drop for Session {
    fn drop(&mut self) {
        device_status::remove_host(&self.0);
    }
}

pub(crate) fn install(prompts: Arc<Prompts>) -> Session {
    let backend = Arc::new(DesktopRadio {
        snapshot: RwLock::new(read()),
        prompts,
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
fn read() -> Option<Sample> {
    let (status, radio) = windows::read()?;
    Some(Sample { status, radio })
}

#[cfg(not(any(windows, target_os = "linux")))]
fn read() -> Option<Sample> {
    Some(no_sample())
}

struct Sample {
    status: Status,
    radio: Radio,
    #[cfg(target_os = "linux")]
    modem: Option<(String, String)>,
}

#[cfg(not(windows))]
fn no_sample() -> Sample {
    let (status, radio) = no_modem();
    Sample {
        status,
        radio,
        #[cfg(target_os = "linux")]
        modem: None,
    }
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

#[cfg(target_os = "linux")]
use linux::sms_transport;
#[cfg(windows)]
use windows::sms_transport;

#[cfg(not(any(windows, target_os = "linux")))]
fn sms_transport(_sample: &Sample) -> Option<sms::Transport> {
    None
}
