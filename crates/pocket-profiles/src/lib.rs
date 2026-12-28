//! Calibration stays pinned for the process. Deletion only changes which devices
//! can be selected for future launches.
//! The CPU and GPU retain resolved coefficients, never file paths or parser state.
pub mod builtins;
pub mod cpu;
pub mod gpu;
mod storage;

use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{OnceLock, RwLock},
};
pub use storage::{
    export_profile, export_profile_to, import_profile, prepare_removal, profile_files,
    read_profile, ProfileFile, MAX_PROFILE_BYTES,
};

/// Stable across renames and portable between Android, Linux and Windows.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Id([u8; 32]);

impl Id {
    pub const fn new(text: &str) -> Self {
        let bytes = text.as_bytes();
        assert!(!bytes.is_empty() && bytes.len() <= 32);
        let mut id = [0; 32];
        let mut i = 0;
        while i < bytes.len() {
            assert!(Self::allowed(bytes[i]));
            id[i] = bytes[i];
            i += 1;
        }
        Self(id)
    }

    const fn allowed(c: u8) -> bool {
        c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_' || c == b'-'
    }

    pub fn as_str(&self) -> &str {
        std::str::from_utf8(&self.0)
            .expect("ASCII ID")
            .trim_end_matches('\0')
    }
}

impl std::str::FromStr for Id {
    type Err = &'static str;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s.is_empty() || s.len() > 32 || !s.bytes().all(Self::allowed) {
            return Err("expected 1–32 lowercase letters, digits, '-' or '_'");
        }
        Ok(Self::new(s))
    }
}
impl std::borrow::Borrow<str> for Id {
    fn borrow(&self) -> &str {
        self.as_str()
    }
}
impl std::fmt::Debug for Id {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}
impl Serialize for Id {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}
impl<'de> Deserialize<'de> for Id {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

#[derive(Debug, Deserialize, Clone, Copy, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    PocketPc,
    Gizmondo,
}

#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Device {
    pub name: String,
    pub platform: Platform,
    pub cpu: Id,
    pub gpu: Option<Id>,
    #[serde(default)]
    order: u16,
}

#[derive(Default)]
pub struct Catalog {
    cpus: BTreeMap<Id, cpu::Model>,
    gpus: BTreeMap<Id, gpu::Model>,
    devices: BTreeMap<Id, Device>,
    choices: RwLock<Vec<Id>>,
    diagnostics: Vec<String>,
}

pub use builtins::{GIZMONDO, UNICORN};

impl Catalog {
    pub fn cpu(&self, id: &str) -> Option<&cpu::Model> {
        self.cpus.get(id)
    }
    pub fn gpu(&self, id: &str) -> Option<&gpu::Model> {
        self.gpus.get(id)
    }
    pub fn device(&self, id: Id) -> Option<&Device> {
        let device = self.devices.get(&id)?;
        if device.platform == Platform::PocketPc && !self.choices.read().unwrap().contains(&id) {
            return None;
        }
        Some(device)
    }

    pub fn pocket_pc(&self) -> Vec<Id> {
        self.choices.read().unwrap().clone()
    }

    fn validate_device(&self, id: Id, d: &Device) -> Result<(), String> {
        if d.name.trim().is_empty() || d.name.len() > 128 || d.name.contains(char::is_control) {
            return Err("expected a single-line name of at most 128 bytes".into());
        }
        if d.name.trim().eq_ignore_ascii_case("Unicorn ARM CPU")
            || self.devices.iter().any(|(key, other)| {
                *key != id && other.name.trim().eq_ignore_ascii_case(d.name.trim())
            })
        {
            return Err(format!("Device name already in use: {}", d.name));
        }
        if !self.cpus.contains_key(&d.cpu) {
            return Err(format!("unknown CPU {:?}", d.cpu));
        }
        let console = d.platform == Platform::Gizmondo;
        if console != (id == GIZMONDO) {
            return Err("only the gizmondo device can bind the console profile".into());
        }
        let driver = d
            .gpu
            .map(|gpu| {
                self.gpus
                    .get(&gpu)
                    .map(|g| g.compatibility)
                    .ok_or_else(|| format!("unknown GPU {gpu:?}"))
            })
            .transpose()?;
        if console != (driver == Some(gpu::Compatibility::GoForce4500)) {
            return Err("the GoForce 4500 driver belongs to Gizmondo only".into());
        }
        Ok(())
    }

    fn order_choices(&mut self) {
        let mut choices: Vec<_> = self
            .devices
            .iter()
            .filter(|(_, device)| device.platform == Platform::PocketPc)
            .map(|(&id, device)| (device.order, &device.name, id))
            .collect();
        choices.sort_unstable();
        let ids = self.choices.get_mut().unwrap();
        ids.push(UNICORN);
        ids.extend(choices.into_iter().map(|(_, _, id)| id));
    }
}

struct Active {
    root: PathBuf,
    catalog: Catalog,
}

static ACTIVE: OnceLock<Active> = OnceLock::new();

pub fn initialize(root: &Path) -> &'static [String] {
    &ACTIVE
        .get_or_init(|| Active {
            root: root.to_owned(),
            catalog: storage::load(root),
        })
        .catalog
        .diagnostics
}

/// Call only after the library has committed the device removal.
pub fn retire_device(root: &Path, id: Id) {
    if let Some(active) = ACTIVE.get().filter(|a| a.root == root) {
        if id != UNICORN && !builtins::DEVICES.iter().any(|&(key, _)| key == id) {
            active
                .catalog
                .choices
                .write()
                .unwrap()
                .retain(|&key| key != id);
        }
    }
}

/// Standalone engine users and tests use the same embedded TOML without disk I/O.
pub fn catalog() -> &'static Catalog {
    ACTIVE.get().map_or_else(storage::bundled, |a| &a.catalog)
}
