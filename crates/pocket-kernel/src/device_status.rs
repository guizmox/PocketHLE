//! Host radio/SIM snapshot, with no host subscriptions or guest identifiers.
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Status {
    pub airplane: Option<bool>,
    /// Android SIM_STATE values; 0 means unknown, 1 absent, 5 ready.
    pub sim: u8,
    /// Android ServiceState: 0 in service, 1 out, 2 emergency, 3 powered off.
    pub cellular: u8,
    pub active_sync: bool,
}
impl Status {
    pub const UNKNOWN: Self = Self {
        airplane: None,
        sim: 0,
        cellular: 255,
        active_sync: false,
    };
    pub fn from_packed(v: u32) -> Self {
        Self {
            airplane: match v as u8 {
                1 => Some(false),
                2 => Some(true),
                _ => None,
            },
            sim: (v >> 8) as u8,
            cellular: (v >> 16) as u8,
            active_sync: false,
        }
    }
    pub fn shell_bits(self) -> u32 {
        u32::from(self.airplane == Some(true))
            | (u32::from(matches!(self.cellular, 0..=2) && self.airplane != Some(true)) << 2)
            | (u32::from(self.active_sync) << 6)
    }
}
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(default)]
pub struct Radio {
    pub operator: Option<String>,
    pub operator_code: Option<String>,
    pub modem_model: Option<String>,
    pub modem_revision: Option<String>,
    /// Normalized reception quality, from 0 to 100.
    pub signal_percent: Option<u8>,
    pub data_connected: Option<bool>,
    pub pin_lock_enabled: Option<bool>,
}

/// Virtual modem and subscriber identifiers owned by a launch profile.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct SimulatedIdentity {
    pub imei: String,
    pub imsi: String,
    pub number: String,
}

impl Default for SimulatedIdentity {
    fn default() -> Self {
        Self {
            imei: "000000000000018".into(),
            imsi: "001010000000001".into(),
            // NANP number reserved for fictional use.
            number: "+12025550101".into(),
        }
    }
}

impl SimulatedIdentity {
    pub const MAX_NUMBER_LEN: usize = 14;

    pub fn normalize(&mut self) -> Result<(), &'static str> {
        fn digits(value: &str) -> bool {
            !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit())
        }

        let imei = self.imei.trim();
        let imsi = self.imsi.trim();
        let number = self.number.trim();
        if imei.len() != 15 || !digits(imei) {
            return Err("Enter a 15-digit IMEI.");
        }
        if !(5..=15).contains(&imsi.len()) || !digits(imsi) {
            return Err("Enter an IMSI with 5 to 15 digits.");
        }
        // GTShell passes a 15-WCHAR buffer including the final NUL.
        if number.len() > Self::MAX_NUMBER_LEN
            || !digits(number.strip_prefix('+').unwrap_or(number))
        {
            return Err(
                "Enter a phone number of up to 14 characters, including an optional leading +.",
            );
        }
        self.imei = imei.to_owned();
        self.imsi = imsi.to_owned();
        self.number = number.to_owned();
        Ok(())
    }
}

/// Session policy for the Gizmondo radio exposed to guest applications.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum RadioMode {
    #[default]
    Off,
    Host {
        /// Virtual equipment identity supplied by an installed Gizmondo profile.
        imei: Option<Arc<str>>,
    },
    Simulated {
        data_connected: bool,
        operator: Arc<str>,
        signal_percent: u8,
        identity: Arc<SimulatedIdentity>,
    },
}

impl RadioMode {
    pub fn is_host(&self) -> bool {
        matches!(self, Self::Host { .. })
    }

    pub fn imei(&self) -> Option<&str> {
        match self {
            Self::Host { imei } => imei.as_deref(),
            Self::Simulated { identity, .. } => Some(identity.imei.as_str()),
            Self::Off => None,
        }
    }

    pub fn simulated_identity(&self) -> Option<&SimulatedIdentity> {
        match self {
            Self::Simulated { identity, .. } => Some(identity),
            _ => None,
        }
    }

    pub fn status(&self) -> Status {
        match self {
            Self::Host { .. } => host_status(),
            Self::Simulated { .. } => Status {
                airplane: Some(false),
                sim: 5,
                cellular: 0,
                active_sync: false,
            },
            Self::Off => Status {
                airplane: Some(true),
                sim: 1,
                cellular: 3,
                active_sync: false,
            },
        }
    }

    pub fn radio(&self) -> Radio {
        match self {
            Self::Off => Radio::default(),
            Self::Host { .. } => host_radio(),
            Self::Simulated {
                data_connected,
                operator,
                signal_percent,
                ..
            } => Radio {
                operator: Some(operator.to_string()),
                operator_code: Some("00101".into()),
                modem_model: Some("PocketHLE GSM".into()),
                modem_revision: Some("1.0.0.0".into()),
                signal_percent: Some(*signal_percent),
                data_connected: Some(*data_connected),
                pin_lock_enabled: Some(false),
            },
        }
    }
}

pub fn submit_sms(message: crate::sms::Message) -> Option<Box<dyn crate::sms::Operation>> {
    let backend = cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .backend
        .clone()?;
    backend.submit_sms(message)
}

pub trait Backend: Send + Sync {
    fn read(&self) -> Option<Status>;

    fn submit_sms(&self, _message: crate::sms::Message) -> Option<Box<dyn crate::sms::Operation>> {
        None
    }

    fn radio(&self) -> Option<Radio> {
        None
    }
}
struct Cache {
    backend: Option<Arc<dyn Backend>>,
    sample: Status,
    at: Option<Instant>,
}
fn cache() -> &'static Mutex<Cache> {
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    CACHE.get_or_init(|| {
        Mutex::new(Cache {
            backend: None,
            sample: Status::UNKNOWN,
            at: None,
        })
    })
}
pub fn install_host(backend: Arc<dyn Backend>) {
    let mut c = cache().lock().unwrap_or_else(|e| e.into_inner());
    c.backend = Some(backend);
    c.at = None;
}
pub fn remove_host(backend: &Arc<dyn Backend>) {
    let mut c = cache().lock().unwrap_or_else(|e| e.into_inner());
    if c.backend
        .as_ref()
        .is_some_and(|current| Arc::ptr_eq(current, backend))
    {
        c.backend = None;
        c.at = None;
    }
}

/// Physical radio observations for guest telephony.
pub fn host_status() -> Status {
    let mut c = cache().lock().unwrap_or_else(|e| e.into_inner());
    if c.backend.is_none() {
        return Status::UNKNOWN;
    }
    sample(&mut c)
}

/// Keep platform calls outside the cache lock.
fn host_radio() -> Radio {
    let backend = cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .backend
        .clone();
    backend
        .and_then(|backend| backend.radio())
        .unwrap_or_default()
}

fn sample(c: &mut Cache) -> Status {
    if c.at.map_or(true, |t| t.elapsed() >= Duration::from_secs(1)) {
        c.sample = match &c.backend {
            Some(b) => b.read().unwrap_or(Status::UNKNOWN),
            None => Status::UNKNOWN,
        };
        c.at = Some(Instant::now());
    }
    c.sample
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unknown_absent_emergency_and_airplane_are_distinct() {
        assert_eq!(Status::UNKNOWN.shell_bits(), 0);
        assert_eq!(RadioMode::Off.status().shell_bits(), 1);
        let on = Status::from_packed(1 | (5 << 8));
        assert_eq!(on.shell_bits(), 4);
        assert_eq!(on.sim, 5);
        assert_eq!(
            Status::from_packed(2 | (1 << 8) | (3 << 16)).shell_bits(),
            1
        );
        assert_eq!(
            Status::from_packed(1 | (1 << 8) | (2 << 16)).shell_bits(),
            4
        );
        assert!(!Status::from_packed(u32::MAX).active_sync);
    }
    #[test]
    fn snapshots_are_cached_failures_unknown_and_replaced_backends_release() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        struct Probe(AtomicUsize);
        impl Backend for Probe {
            fn read(&self) -> Option<Status> {
                self.0.fetch_add(1, Ordering::Relaxed);
                Some(RadioMode::Off.status())
            }
        }
        let probe = Arc::new(Probe(AtomicUsize::new(0)));
        let weak = Arc::downgrade(&probe);
        install_host(probe.clone());
        for _ in 0..100 {
            assert_eq!(host_status(), RadioMode::Off.status());
        }
        assert_eq!(probe.0.load(Ordering::Relaxed), 1);
        drop(probe);
        struct Failed;
        impl Backend for Failed {
            fn read(&self) -> Option<Status> {
                None
            }
        }
        let failed: Arc<dyn Backend> = Arc::new(Failed);
        install_host(failed.clone());
        assert!(weak.upgrade().is_none());
        assert_eq!(host_status(), Status::UNKNOWN);
        remove_host(&failed);
        assert_eq!(host_status(), Status::UNKNOWN);
    }
}
