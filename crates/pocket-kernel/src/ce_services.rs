//! Device-owned CE registrations. Provider metadata is not an activated driver.
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{
        atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering},
        Arc, Mutex,
    },
};
mod directory;
mod legacy_notifications;
mod shell_call;
pub use legacy_notifications::{FileChange, LegacyNotifications};
pub use shell_call::{
    ShellCall, ShellCallKey, ShellCallStatus, API_SET as LEGACY_SHEL_API_SET,
    MAX_PATH_UNITS as SHELL_PATH_UNITS, METHOD as SHEL_CREATE_EXPLORER_INSTANCE,
};
/// The selected device ABI, not a PE's minimum supported OS version.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ApiSetAbi {
    #[default]
    Ce5,
    Ce6,
}
impl ApiSetAbi {
    pub fn for_image_version(version: (u32, u32, u32)) -> Option<Self> {
        match version {
            (2, 11, _) | (3..=5, _, _) => Some(Self::Ce5),
            (6, _, _) => Some(Self::Ce6),
            _ => None,
        }
    }

    pub fn signature_bits(self) -> u8 {
        match self {
            Self::Ce5 => 32,
            Self::Ce6 => 64,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiSet {
    pub owner: u32,
    pub name: [u8; 4],
    pub methods: Vec<u32>,
    pub direct_methods: Option<Vec<u32>>,
    pub error_handler: Option<u32>,
    pub signatures: Vec<u64>,
    pub signature_bits: u8,
    pub id: Option<u32>,
}

pub(crate) fn valid_api_set_id(id: u32) -> bool {
    let index = id & !0x8000_0000;
    (1..128).contains(&index)
}
#[derive(Default, Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    api_set_abi: ApiSetAbi,
    pub(crate) sets: BTreeMap<u32, ApiSet>,
    registrations: BTreeMap<String, (String, BTreeSet<u32>)>,
    pending: VecDeque<(String, String)>,
    afs: BTreeMap<i32, (u32, String)>,
    next_afs: i32,
    pub(crate) clock_offset: i64,
    next_power: u64,
    suspended: Option<(u32, u64)>,
    #[serde(skip)]
    pub(crate) legacy_notifications: LegacyNotifications,
}
#[derive(Default)]
struct Device {
    data: Mutex<Snapshot>,
    suspended: AtomicU64,
    pending: AtomicBool,
    providers: AtomicBool,
    file_callback: AtomicBool,
    directory_watches: AtomicBool,
    clock: AtomicI64,
    restored: Mutex<Option<Snapshot>>,
    shell_calls: Mutex<shell_call::Calls>,
}
#[derive(Default, Clone)]
pub struct Context(Arc<Device>);
fn command(event: u32) -> Option<&'static str> {
    Some(match event {
        1 => "AppRunAfterTimeChange",
        2 => "AppRunAfterSync",
        3 => "AppRunAtAcPowerOn",
        4 => "AppRunAtAcPowerOff",
        5 => "AppRunAtNetConnect",
        6 => "AppRunAtNetDisconnect",
        7 => "AppRunDeviceChange",
        8 => "AppRunAtIrDiscovery",
        9 => "AppRunAtRs232Detect",
        10 => "AppRunAfterRestore",
        11 => "AppRunAfterWakeup",
        12 => "AppRunAfterTzChange",
        13 => "AppRunAfterExtendedEvent",
        14 => "AppRunAfterRndisFnDetected",
        15 => "AppRunAfterInternetProxyChange",
        _ => return None,
    })
}
fn key(s: &str) -> String {
    s.replace('/', "\\").to_lowercase()
}

pub(crate) fn valid_api_set_name(name: &[u8; 4]) -> bool {
    // Three-character system names such as AFD use a trailing NUL.
    name[0] != 0
        && name
            .iter()
            .skip_while(|&&byte| byte != 0)
            .all(|&byte| byte == 0)
}

impl Snapshot {
    pub fn validate(&self) -> Result<(), String> {
        let invalid = || "invalid CE service checkpoint".to_string();
        if self.sets.len() > 128
            || self.registrations.len() > 1024
            || self.pending.len() > 16384
            || self.afs.len() > 1024
            || self.next_afs < 0
        {
            return Err(invalid());
        }
        let mut ids = BTreeSet::new();
        let mut names = BTreeSet::new();
        for (&h, s) in &self.sets {
            if h == 0
                || s.owner == 0
                || !valid_api_set_name(&s.name)
                || s.methods.is_empty()
                || s.methods.len() > 256
                || s.methods.len() != s.signatures.len()
                || s.signature_bits != self.api_set_abi.signature_bits()
                || (s.signature_bits == 32 && s.signatures.iter().any(|s| *s > u32::MAX as u64))
                || s.methods.iter().any(|m| *m != 0 && *m < 0x1000)
                || s.error_handler.is_some_and(|entry| entry < 0x1000)
                || s.direct_methods.as_ref().is_some_and(|methods| {
                    methods.len() != s.methods.len()
                        || methods.iter().any(|m| *m != 0 && *m < 0x1000)
                })
            {
                return Err(invalid());
            }
            if let Some(id) = s.id {
                if !valid_api_set_id(id) || !ids.insert(id) || !names.insert(s.name) {
                    return Err(invalid());
                }
            }
        }
        for (k, (name, events)) in &self.registrations {
            if name.is_empty()
                || name.encode_utf16().count() > 1024
                || name.contains('\0')
                || *k != key(name)
                || events.is_empty()
                || events.iter().any(|e| command(*e).is_none())
            {
                return Err(invalid());
            }
        }
        let mut requests = BTreeSet::new();
        for (app, args) in &self.pending {
            if !self
                .registrations
                .values()
                .any(|(a, es)| a == app && es.iter().any(|e| command(*e) == args.split(' ').next()))
                || args.encode_utf16().count() > 1100
                || !requests.insert((app, args))
            {
                return Err(invalid());
            }
        }
        let mut afs_names = BTreeSet::new();
        for (&id, (owner, name)) in &self.afs {
            if id <= 0
                || id > self.next_afs
                || *owner == 0
                || !valid_afs(name)
                || !afs_names.insert(name)
            {
                return Err(invalid());
            }
        }
        if self
            .suspended
            .is_some_and(|(owner, g)| owner == 0 || g == 0 || g > self.next_power)
        {
            return Err(invalid());
        }
        self.legacy_notifications.validate()?;
        Ok(())
    }
    fn emit(&mut self, event: u32, suffix: &str) -> Result<(), u32> {
        if suffix.encode_utf16().count() > 1024 || suffix.contains('\0') {
            return Err(87);
        }
        let Some(base) = command(event) else {
            return Err(87);
        };
        let cmd = if suffix.is_empty() {
            base.to_string()
        } else {
            format!("{base} {suffix}")
        };
        let extra: Vec<_> = self
            .registrations
            .values()
            .filter(|(app, es)| {
                es.contains(&event) && !self.pending.iter().any(|(a, c)| a == app && *c == cmd)
            })
            .map(|(a, _)| (a.clone(), cmd.clone()))
            .collect();
        if self.pending.len() + extra.len() > 16384 {
            return Err(8);
        }
        self.pending.extend(extra);
        Ok(())
    }
    pub(crate) fn valid_power_generation(&self, g: u64) -> bool {
        g > 0 && g <= self.next_power
    }
    pub fn api_set_signature_bits(&self) -> u8 {
        self.api_set_abi.signature_bits()
    }
    pub fn api_sets(&self) -> impl Iterator<Item = (u32, &ApiSet)> {
        self.sets.iter().map(|(h, s)| (*h, s))
    }
    pub fn owners(&self) -> impl Iterator<Item = u32> + '_ {
        self.sets
            .values()
            .map(|s| s.owner)
            .chain(self.afs.values().map(|(p, _)| *p))
            .chain(self.suspended.map(|s| s.0))
            .chain(self.legacy_notifications.file_owner())
            .chain(
                self.legacy_notifications
                    .watches
                    .values()
                    .map(directory::Watch::owner),
            )
    }
}
fn valid_afs(s: &str) -> bool {
    !s.trim().is_empty()
        && s.encode_utf16().count() < 260
        && !matches!(s, "." | "..")
        && !s.contains(['\0', '/', '\\', ':'])
        && s == s.to_lowercase()
}
impl Context {
    pub(crate) fn with<T>(
        &self,
        f: impl FnOnce(&mut Snapshot) -> Result<T, u32>,
    ) -> Result<T, u32> {
        let mut data = self.0.data.lock().map_err(|_| 29u32)?;
        let result = f(&mut data);
        self.0
            .pending
            .store(!data.pending.is_empty(), Ordering::Release);
        self.0.clock.store(data.clock_offset, Ordering::Release);
        self.0
            .providers
            .store(!data.sets.is_empty(), Ordering::Release);
        self.0.directory_watches.store(
            !data.legacy_notifications.watches.is_empty(),
            Ordering::Release,
        );
        self.0.file_callback.store(
            data.legacy_notifications.file_owner().is_some(),
            Ordering::Release,
        );
        result
    }
    pub fn has_directory_watches(&self) -> bool {
        self.0.directory_watches.load(Ordering::Acquire)
    }
    pub fn has_file_listeners(&self) -> bool {
        self.has_file_callback() || self.has_directory_watches()
    }
    pub fn configure_api_set_abi(&self, abi: ApiSetAbi) -> Result<(), u32> {
        self.with(|d| {
            if !d.sets.is_empty() && d.api_set_abi != abi {
                return Err(170);
            }
            d.api_set_abi = abi;
            Ok(())
        })
    }
    pub fn api_set_signature_bits(&self) -> Result<u8, u32> {
        self.with(|d| Ok(d.api_set_abi.signature_bits()))
    }
    pub fn finish_restore(&self) -> Result<(), String> {
        *self
            .0
            .restored
            .lock()
            .map_err(|_| "CE service restore poisoned")? = None;
        Ok(())
    }
    pub fn named_event(name: &str) -> Option<&str> {
        let prefix = r"\\.\Notifications\NamedEvents\";
        name.get(..prefix.len())
            .filter(|p| p.eq_ignore_ascii_case(prefix))
            .map(|_| &name[prefix.len()..])
    }
    pub fn capture(&self) -> Result<Snapshot, String> {
        let s = self
            .0
            .data
            .lock()
            .map_err(|_| "CE service state poisoned")?
            .clone();
        if !self
            .0
            .shell_calls
            .lock()
            .map_err(|_| "CE shell call state poisoned")?
            .is_idle()
        {
            return Err("A WinCE shell service call is in progress".into());
        }
        s.validate()?;
        Ok(s)
    }
    /// Each reconstructed process must carry the same device service image.
    pub fn restore(&self, s: Snapshot) -> Result<(), String> {
        s.validate()?;
        let mut prior = self
            .0
            .restored
            .lock()
            .map_err(|_| "CE service restore poisoned")?;
        if let Some(old) = prior.as_ref() {
            if old != &s {
                return Err("conflicting shared CE service checkpoints".into());
            }
            return Ok(());
        }
        let mut data = self
            .0
            .data
            .lock()
            .map_err(|_| "CE service state poisoned")?;
        *data = s.clone();
        self.0
            .pending
            .store(!s.pending.is_empty(), Ordering::Release);
        self.0.clock.store(s.clock_offset, Ordering::Release);
        self.0
            .providers
            .store(!s.sets.is_empty(), Ordering::Release);
        self.0.directory_watches.store(
            !s.legacy_notifications.watches.is_empty(),
            Ordering::Release,
        );
        self.0.file_callback.store(
            s.legacy_notifications.file_owner().is_some(),
            Ordering::Release,
        );
        self.0
            .suspended
            .store(s.suspended.map_or(0, |s| s.1), Ordering::Release);
        *prior = Some(s);
        Ok(())
    }
    pub fn register_event(&self, name: String, event: u32) -> Result<(), u32> {
        if name.is_empty()
            || name.encode_utf16().count() > 1024
            || name.contains('\0')
            || (event != 0 && command(event).is_none())
        {
            return Err(87);
        }
        self.with(|d| {
            let name = name.replace('/', "\\");
            if Self::named_event(&name).is_some_and(str::is_empty) {
                return Err(87);
            }
            let k = key(&name);
            if event == 0 {
                d.registrations.remove(&k);
                d.pending.retain(|(a, _)| key(a) != k);
            } else {
                if !d.registrations.contains_key(&k) && d.registrations.len() >= 1024 {
                    return Err(8);
                }
                d.registrations
                    .entry(k)
                    .or_insert_with(|| (name, BTreeSet::new()))
                    .1
                    .insert(event);
            }
            Ok(())
        })
    }
    pub fn emit(&self, event: u32) -> Result<(), u32> {
        self.with(|d| d.emit(event, ""))
    }
    pub fn emit_with_suffix(&self, event: u32, suffix: &str) -> Result<(), u32> {
        self.with(|d| d.emit(event, suffix))
    }
    pub fn has_notifications(&self) -> bool {
        self.0.pending.load(Ordering::Acquire)
    }
    pub fn pending_event(&self) -> Result<Option<(String, String)>, u32> {
        self.with(|d| Ok(d.pending.front().cloned()))
    }
    pub fn consume_event(&self) -> Result<(), u32> {
        self.with(|d| {
            d.pending.pop_front();
            Ok(())
        })
    }
    pub fn register_afs(&self, owner: u32, name: String) -> Result<i32, u32> {
        let name = name.to_lowercase();
        if !valid_afs(&name) {
            return Err(87);
        }
        self.with(|d| {
            if d.afs.values().any(|(_, n)| *n == name) {
                return Err(183);
            }
            if d.afs.len() >= 1024 {
                return Err(8);
            }
            let id = d.next_afs.checked_add(1).ok_or(8u32)?;
            d.next_afs = id;
            d.afs.insert(id, (owner, name));
            Ok(id)
        })
    }
    pub fn afs_owner(&self, owner: u32, id: i32) -> Result<(), u32> {
        self.with(|d| match d.afs.get(&id) {
            Some((p, _)) if *p == owner => Ok(()),
            Some(_) => Err(5),
            None => Err(87),
        })
    }
    pub fn deregister_afs(&self, owner: u32, id: i32) -> Result<(), u32> {
        self.with(|d| {
            match d.afs.get(&id) {
                Some((p, _)) if *p == owner => {}
                Some(_) => return Err(5),
                None => return Err(87),
            }
            d.afs.remove(&id);
            Ok(())
        })
    }
    pub fn release(&self, owner: u32) -> Result<Vec<u32>, u32> {
        self.0.shell_calls.lock().map_err(|_| 29u32)?.release(owner);
        self.with(|d| {
            let removed = d
                .sets
                .iter()
                .filter_map(|(k, s)| (s.owner == owner).then_some(*k))
                .collect();
            d.sets.retain(|_, s| s.owner != owner);
            d.afs.retain(|_, (p, _)| *p != owner);
            d.legacy_notifications.release(owner);
            if d.suspended.is_some_and(|s| s.0 == owner) {
                d.suspended = None;
                self.0.suspended.store(0, Ordering::Release);
            }
            Ok(removed)
        })
    }
    pub fn suspended_generation(&self) -> u64 {
        self.0.suspended.load(Ordering::Acquire)
    }
    pub fn suspend(&self, owner: u32) -> Result<u64, u32> {
        self.with(|d| {
            if let Some((_, g)) = d.suspended {
                return Ok(g);
            }
            let g = d.next_power.checked_add(1).ok_or(8u32)?;
            d.next_power = g;
            d.suspended = Some((owner, g));
            self.0.suspended.store(g, Ordering::Release);
            Ok(g)
        })
    }
    pub fn wake(&self) -> Result<(), u32> {
        self.with(|d| {
            if d.suspended.is_some() {
                d.emit(11, "")?;
                d.suspended = None;
                self.0.suspended.store(0, Ordering::Release);
            }
            Ok(())
        })
    }
    pub fn has_api_sets(&self) -> bool {
        self.0.providers.load(Ordering::Acquire)
    }
    pub fn api_methods(&self, owner: u32) -> Result<Vec<u32>, u32> {
        if !self.has_api_sets() && !self.has_file_callback() {
            return Ok(Vec::new());
        }
        self.with(|s| {
            Ok(s.sets
                .values()
                .filter(|s| s.owner == owner)
                .flat_map(|s| s.methods.iter().copied())
                .chain(s.legacy_notifications.file_entry(owner))
                .collect())
        })
    }
    /// The legacy PSL broadcast visits untyped service sets 31 through 16.
    pub fn legacy_system_services(&self, owner: u32) -> Result<BTreeMap<u32, u32>, u32> {
        self.with(|s| {
            Ok(s.sets
                .values()
                .filter(|set| set.owner == owner)
                .filter_map(|set| {
                    let id = set.id.filter(|id| (16..32).contains(id))?;
                    let method = *set.methods.first()?;
                    (method != 0).then_some((id, method))
                })
                .collect())
        })
    }
    pub fn utc_now(&self) -> Result<std::time::SystemTime, u32> {
        system_time_from_filetime(self.filetime()?).ok_or(87)
    }
    pub fn filetime(&self) -> Result<u64, u32> {
        Ok(
            (host_filetime() + i128::from(self.0.clock.load(Ordering::Acquire)))
                .clamp(0, u64::MAX as i128) as u64,
        )
    }
    pub fn set_filetime(&self, time: u64) -> Result<(), u32> {
        let offset = i64::try_from(i128::from(time) - host_filetime()).map_err(|_| 87u32)?;
        self.with(|d| {
            d.emit(1, "")?;
            d.clock_offset = offset;
            Ok(())
        })
    }
}
pub fn system_time_from_filetime(ft: u64) -> Option<std::time::SystemTime> {
    let delta = ft.abs_diff(116444736000000000);
    let duration = std::time::Duration::new(delta / 10000000, ((delta % 10000000) * 100) as u32);
    if ft >= 116444736000000000 {
        std::time::UNIX_EPOCH.checked_add(duration)
    } else {
        std::time::UNIX_EPOCH.checked_sub(duration)
    }
}
fn host_filetime() -> i128 {
    let t = std::time::SystemTime::now();
    let epoch = std::time::UNIX_EPOCH;
    let delta = match t.duration_since(epoch) {
        Ok(d) => (d.as_nanos() / 100) as i128,
        Err(e) => -((e.duration().as_nanos() / 100) as i128),
    };
    116444736000000000 + delta
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn notifications_cancel_and_restore_without_borrowed_guest_strings() {
        let c = Context::default();
        c.register_event("\\Windows\\SHELL.exe".into(), 1).unwrap();
        c.emit_with_suffix(1, "changed").unwrap();
        c.emit_with_suffix(1, "changed").unwrap();
        let snap = c.capture().unwrap();
        let other = Context::default();
        other.restore(snap.clone()).unwrap();
        assert_eq!(
            other.pending_event().unwrap(),
            Some((
                "\\Windows\\SHELL.exe".into(),
                "AppRunAfterTimeChange changed".into()
            ))
        );
        other.restore(snap).unwrap();
        other
            .register_event("/windows/shell.exe".into(), 0)
            .unwrap();
        assert!(!other.has_notifications());
        assert!(other.pending_event().unwrap().is_none());
    }
    #[test]
    fn contradictory_device_images_fail_without_replacing_live_state() {
        let c = Context::default();
        c.register_afs(1, "Store".into()).unwrap();
        let saved = c.capture().unwrap();
        let out = Context::default();
        out.restore(saved.clone()).unwrap();
        let mut bad = saved;
        bad.afs.clear();
        assert!(out.restore(bad).is_err());
        assert!(out.afs_owner(1, 1).is_ok());
    }
    #[test]
    fn afs_reservations_have_owners_limits_and_monotonic_indices() {
        let c = Context::default();
        let a = c.register_afs(1, "Cards".into()).unwrap();
        assert_eq!(c.register_afs(2, "CARDS".into()), Err(183));
        assert_eq!(c.deregister_afs(2, a), Err(5));
        c.release(1).unwrap();
        assert_eq!(c.afs_owner(1, a), Err(87));
        let b = c.register_afs(2, "Cards".into()).unwrap();
        assert!(b > a);
        for s in ["", " ", ".", "..", "a/b", "a\\b", "a:b"] {
            assert_eq!(c.register_afs(2, s.into()), Err(87));
        }
    }
    #[test]
    fn power_and_clock_are_device_owned_and_snapshotable() {
        let c = Context::default();
        let child = c.clone();
        c.register_event("clock.exe".into(), 1).unwrap();
        let host = host_filetime();
        let t = 116444304000000000;
        c.set_filetime(t).unwrap();
        assert!((t..t + 10000000).contains(&child.filetime().unwrap()));
        assert!(host_filetime() >= host);
        let g = c.suspend(1).unwrap();
        assert_eq!(child.suspended_generation(), g);
        let restored = Context::default();
        restored.restore(c.capture().unwrap()).unwrap();
        assert_eq!(restored.suspended_generation(), g);
        restored.release(2).unwrap();
        assert_eq!(restored.suspended_generation(), g);
        restored.wake().unwrap();
        assert_eq!(restored.suspended_generation(), 0);
        assert!(restored.suspend(2).unwrap() > g);
    }
    #[test]
    fn poisoning_cannot_publish_new_registrations() {
        let c = Context::default();
        let d = c.clone();
        assert!(std::thread::spawn(move || {
            let _g = d.0.data.lock().unwrap();
            panic!("probe")
        })
        .join()
        .is_err());
        assert_eq!(c.register_afs(1, "x".into()), Err(29));
        assert!(c.capture().is_err());
    }
}
