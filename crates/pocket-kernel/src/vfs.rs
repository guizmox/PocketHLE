//! Tiny virtual file system that backs `coredll`'s file APIs.
//!
//! Goals:
//!
//! * Map a single host directory to the WinCE root `\` (or any
//!   configurable mount prefix). All guest paths under that prefix
//!   are resolved against the host directory; everything else fails
//!   with `ERROR_PATH_NOT_FOUND`.
//! * Hand out integer "handles" so the dispatcher can store them in
//!   guest registers without needing to push raw [`std::fs::File`]
//!   objects into the emulator's address space.
//! * Reject any path that tries to escape the mount root via `..`.
//!
//! What it explicitly does NOT do:
//!
//! * Real WinCE attribute / security model.
//! * Asynchronous I/O.
//! * Memory-mapped files.

use rmp3::{Frame, RawDecoder, MAX_SAMPLES_PER_FRAME};
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::fs::{File, OpenOptions};
use std::io::{BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Shared backing directory for the Pocket PC root mount.
pub const POCKETPC_OBJECT_STORE: &str = "object-store-pocketpc";

#[path = "vfs_contract.rs"]
mod contracts;
#[path = "vfs_mapping.rs"]
mod mapping;
pub(crate) use contracts::read_snapshot_record;
pub use contracts::{
    ConsoleSnapshot, CopyProgress, FileInfo, FindEntry, MetadataSnapshot, OpenResult,
    SnapshotFileCommit, TemporaryFiles, VfsFileSnapshot, VfsShared,
};
pub use mapping::MappedFile;
#[path = "vfs_pal.rs"]
mod pal;
use pal::{LegacyPalState, PalNotification, PalState};
pub use pal::{PalOpen, PalQuery};

/// `INVALID_HANDLE_VALUE` from `<windows.h>`.
pub const INVALID_HANDLE_VALUE: u32 = 0xFFFF_FFFF;

/// First handle handed out. Picked to be obviously not a small Win32
/// pseudo-handle and not collide with the GDI fake-handle range.
const HANDLE_BASE: u32 = 0x4000_0000;

/// Windows CE exposes every mounted volume as a `Vol:` pseudo-file
/// inside it, so `CreateFileW("\\SD Card\\Vol:")` yields a handle that
/// `DeviceIoControl` accepts for storage queries. It is not a byte
/// stream — nothing reads or writes it.
const VOLUME_SPECIAL_FILE: &str = "vol:";

/// The Gizmondo's hardware MP3 decoder, exposed by Windows CE as the
/// stream device `MAS1:` (the Micronas MAS chip behind the console's
/// audio). A title plays music by opening it, configuring it with a
/// `DeviceIoControl`, and then writing MP3 frames to it.
///
/// It has to open even though nothing here decodes MP3, because a
/// missing device is not a case these games handle: Ball Busters builds
/// its music player by opening `MAS1:` first and the file second, and on
/// failure leaves the player zeroed — then calls it anyway on the next
/// loading tick and dereferences a NULL stream. Accepting the device and
/// swallowing the frames is what lets the game past its loading screen.
const MP3_DECODER_DEVICE: &str = "mas1:";

/// Conventional DOS alias for a long name with no colliding sibling. Collision
/// numbers depend on the original filesystem's allocation order, which a CAB
/// does not retain; never guess which long name an ambiguous alias identifies.
fn short_name(name: &str) -> Option<String> {
    let name = name.trim_end_matches([' ', '.']);
    let (stem, extension) = name.rsplit_once('.').unwrap_or((name, ""));
    let valid = |c: char| c.is_ascii_alphanumeric() || "$%'-_@~`!(){}^#&".contains(c);
    if !stem.is_empty()
        && stem.len() <= 8
        && extension.len() <= 3
        && stem.chars().all(valid)
        && extension.chars().all(valid)
    {
        return None;
    }
    let clean = |part: &str, limit| {
        part.chars()
            .filter(|c| !matches!(c, ' ' | '.'))
            .map(|c| {
                if valid(c) {
                    c.to_ascii_uppercase()
                } else {
                    '_'
                }
            })
            .take(limit)
            .collect::<String>()
    };
    let stem = clean(stem, 6);
    if stem.is_empty() {
        return None;
    }
    let extension = clean(extension, 3);
    Some(if extension.is_empty() {
        format!("{stem}~1")
    } else {
        format!("{stem}~1.{extension}")
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Read,
    Write,
    ReadWrite,
}

#[derive(Debug)]
pub struct OpenFile {
    pub host_path: PathBuf,
    pub access: Access,
    pub file: File,
    // CRT read-ahead belongs to the shared open description, like its cursor.
    // Win32 I/O synchronizes it before using the underlying file directly.
    stdio_reader: Option<BufReader<File>>,
    /// Whether the CRT stream was opened in text mode (`fopen` without
    /// `b`). Only the stdio layer in `pocket-winceapi` consults this —
    /// `CreateFileW` has no text mode on Windows CE, so handles opened
    /// there are always binary.
    pub text_mode: bool,
    lease: Option<Arc<contracts::Lease>>,
    append: bool,
    for_mapping: bool,
}

impl OpenFile {
    fn sync_stdio(&mut self) -> std::io::Result<()> {
        if let Some(reader) = self.stdio_reader.as_mut() {
            let position = reader.stream_position()?;
            self.file.seek(SeekFrom::Start(position))?;
            self.stdio_reader = None;
        }
        Ok(())
    }
}

// MPEG Layer III frame size, used to retain a split frame until the next
// compressed buffer arrives. Passing an incomplete tail to minimp3 lets its
// garbage scan consume it and reset the reservoir, causing clicks/lost frames.
fn mp3_frame_bytes(header: &[u8]) -> Option<usize> {
    if header.len() < 4 || header[0] != 0xff || header[1] & 0xe0 != 0xe0 {
        return None;
    }
    let version = (header[1] >> 3) & 3;
    if version == 1 || (header[1] >> 1) & 3 != 1 {
        return None;
    }
    let index = (header[2] >> 4) as usize;
    let rate_index = ((header[2] >> 2) & 3) as usize;
    if index == 0 || index == 15 || rate_index == 3 {
        return None;
    }
    let rates = [44100usize, 48000, 32000];
    let bitrate = if version == 3 {
        [
            0usize, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0,
        ][index]
    } else {
        [
            0usize, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160, 0,
        ][index]
    };
    let rate = rates[rate_index]
        / if version == 3 {
            1
        } else if version == 2 {
            2
        } else {
            4
        };
    let coefficient = if version == 3 { 144000 } else { 72000 };
    Some(coefficient * bitrate / rate + ((header[2] >> 1) & 1) as usize)
}

struct Mp3DecoderState {
    stream_key: u32,
    decoder: RawDecoder,
    callback_event: u32,
    pending: VecDeque<(u64, u64)>, // cumulative PCM samples / compressed bytes
    completed_samples: u64,
    completed_bytes: u64,
    played_bytes: u64,
    bytes_seen: u64,
    encoded: Vec<u8>,
    decoded_offset: usize,
    pcm: Vec<i16>,
    sample_rate: u32,
    channels: u16,
    started: bool,
    paused: bool,
    volume: u32,
}

impl std::fmt::Debug for Mp3DecoderState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Mp3DecoderState")
            .field("bytes_seen", &self.bytes_seen)
            .field("pending", &self.pending)
            .field("callback_event", &self.callback_event)
            .finish_non_exhaustive()
    }
}

/// A handle opened on a volume's `Vol:` pseudo-file instead of on a
/// regular file. Carries the mount it names so `DeviceIoControl` can
/// report that volume's size and free space.
#[derive(Debug, Clone)]
pub struct OpenVolume {
    /// Guest mount prefix, lower-cased with `/` separators (`/sd card/`).
    pub prefix: String,
    /// Host directory backing the volume.
    pub host_dir: PathBuf,
    /// Whether the mount refuses writes.
    pub read_only: bool,
}

impl OpenVolume {
    /// The card's serial number, as the storage driver would report it.
    ///
    /// Real removable media carries one, and a guest that asks for it and
    /// gets zero concludes there is no card in the slot. Gizmondo titles
    /// do exactly that during startup, so a volume has to have a serial
    /// for one to boot at all.
    ///
    /// Gizmondo's card marker is not a raw serial: the same-named file in
    /// a GZGA (game) or GZAP (application) directory, or in a flattened root, stores
    /// `numeric_id - serial - 1`, modulo 2^32.
    /// Decode it so all titles from one card report the same volume identity.
    /// Other volumes keep a stable serial derived from their host path.
    pub fn serial(&self) -> u32 {
        if let Some(declared) = self.declared_serial() {
            return declared;
        }
        // FNV-1a over the host path, forced non-zero.
        let mut hash: u32 = 0x811c_9dc5;
        for byte in self.host_dir.to_string_lossy().as_bytes() {
            hash ^= u32::from(*byte);
            hash = hash.wrapping_mul(0x0100_0193);
        }
        hash | 1
    }

    /// The serial this volume's own contents declare, if it carries a
    /// game-directory marker file. See [`Self::serial`].
    fn declared_serial(&self) -> Option<u32> {
        let entries = std::fs::read_dir(&self.host_dir).ok()?;
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if !kind.is_dir() && !kind.is_file() {
                continue;
            }
            let name = entry.file_name();
            let upper = name.to_string_lossy().to_ascii_uppercase();
            // Both games (GZGA) and applications (GZAP) use the same
            // four-byte SD-card marker format. CoPilot UK is GZAP200001.
            let Some(digits) = upper
                .strip_prefix("GZGA")
                .or_else(|| upper.strip_prefix("GZAP"))
            else {
                continue;
            };
            if digits.len() != 6 || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
                continue;
            }
            let Ok(numeric_id) = digits.parse::<u32>() else {
                continue;
            };
            // Independent imports flatten the card directory. The same serial
            // marker then sits directly beside autorun.exe (Toy Golf and other
            // SDK titles still validate it against the reported volume serial).
            let marker = if kind.is_dir() {
                entry.path().join(&name)
            } else {
                entry.path()
            };
            let Ok(bytes) = std::fs::read(&marker) else {
                continue;
            };
            if let Ok(four) = <[u8; 4]>::try_from(bytes.as_slice()) {
                let encoded = u32::from_le_bytes(four);
                let serial = numeric_id.wrapping_sub(encoded).wrapping_sub(1);
                log::debug!(
                    "volume {:?} declares serial {serial} in {marker:?}",
                    self.prefix
                );
                return Some(serial);
            }
        }
        None
    }
}

// Host case folding is independent of the guest mount and overlay policy.
fn host_child(dir: &Path, requested: &std::ffi::OsStr) -> PathBuf {
    let wanted = requested.to_string_lossy();
    let mut folded = None;
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name == requested {
                return entry.path();
            }
            if folded.is_none() && name.to_string_lossy().eq_ignore_ascii_case(&wanted) {
                folded = Some(entry.path());
            }
        }
    }
    folded.unwrap_or_else(|| dir.join(requested))
}

/// Exact spelling wins on hosts with case collisions. Folded lookups use
/// the first match in host directory order, just like live resolution.
#[derive(Default)]
struct HostDirectoryNames {
    exact: std::collections::HashSet<std::ffi::OsString>,
    folded: HashMap<String, std::ffi::OsString>,
}

impl HostDirectoryNames {
    fn read(path: &Path) -> Self {
        let mut names = Self::default();
        if let Ok(entries) = std::fs::read_dir(path) {
            for entry in entries.flatten() {
                names.insert(entry.file_name());
            }
        }
        names
    }

    fn read_bounded(path: &Path) -> Option<Self> {
        const MAX_NAMES: usize = 2048;
        let mut names = Self::default();
        for entry in std::fs::read_dir(path).ok()? {
            if names.exact.len() == MAX_NAMES {
                return None;
            }
            names.insert(entry.ok()?.file_name());
        }
        Some(names)
    }

    fn insert(&mut self, name: std::ffi::OsString) {
        self.exact.insert(name.clone());
        self.folded
            .entry(name.to_string_lossy().to_ascii_lowercase())
            .or_insert(name);
    }

    fn find(&self, name: &std::ffi::OsStr) -> Option<&std::ffi::OsStr> {
        self.exact
            .get(name)
            .or_else(|| {
                self.folded
                    .get(&name.to_string_lossy().to_ascii_lowercase())
            })
            .map(std::ffi::OsString::as_os_str)
    }

    fn lookup<'a>(&'a self, name: &'a std::ffi::OsStr) -> &'a std::ffi::OsStr {
        self.find(name).unwrap_or(name)
    }
}

/// Reuse ASCII-folded names for metadata probes in an installed device image.
#[derive(Default)]
struct MetadataDirectoryNames {
    entries: HashMap<PathBuf, (DirectoryStamp, Option<HostDirectoryNames>)>,
}

#[derive(PartialEq, Eq)]
struct DirectoryStamp {
    modified: std::time::SystemTime,
    created: Option<std::time::SystemTime>,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
}

impl DirectoryStamp {
    fn read(path: &Path) -> Option<Self> {
        let metadata = path.metadata().ok()?;
        if !metadata.is_dir() {
            return None;
        }
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Some(Self {
            modified: metadata.modified().ok()?,
            created: metadata.created().ok(),
            #[cfg(unix)]
            identity: (
                metadata.dev(),
                metadata.ino(),
                metadata.ctime(),
                metadata.ctime_nsec(),
            ),
        })
    }
}

impl MetadataDirectoryNames {
    fn child(&mut self, dir: &Path, name: &std::ffi::OsStr) -> PathBuf {
        const MAX_DIRECTORIES: usize = 16;
        let Some(stamp) = DirectoryStamp::read(dir) else {
            self.entries.remove(dir);
            return host_child(dir, name);
        };
        if let Some((before, names)) = self.entries.get(dir) {
            if *before == stamp {
                return Self::lookup(names.as_ref(), dir, name);
            }
        }
        self.entries.remove(dir);
        let names = HostDirectoryNames::read_bounded(dir);
        // If a host-side rename raced the scan, keep the same live lookup as
        // the ordinary resolver and try to index the directory again later.
        if DirectoryStamp::read(dir).as_ref() != Some(&stamp) {
            return host_child(dir, name);
        }
        if self.entries.len() >= MAX_DIRECTORIES {
            self.entries.clear();
        }
        let path = Self::lookup(names.as_ref(), dir, name);
        self.entries.insert(dir.to_path_buf(), (stamp, names));
        path
    }

    fn lookup(names: Option<&HostDirectoryNames>, dir: &Path, name: &std::ffi::OsStr) -> PathBuf {
        let Some(stored) = names.and_then(|names| names.find(name)) else {
            return host_child(dir, name);
        };
        let path = dir.join(stored);
        // Keep exact spelling precedence even when a host change is faster
        // than the filesystem timestamp granularity. Treat misses as live
        // and recheck the folded hit before using it.
        if (stored != name && dir.join(name).symlink_metadata().is_ok())
            || path.symlink_metadata().is_err()
        {
            host_child(dir, name)
        } else {
            path
        }
    }
}

#[derive(Debug, Clone)]
struct Mount {
    storage_card: bool,
    /// Host backing belongs only to this guest mount, even inside another overlay.
    isolated: bool,
    prefix: String,
    /// `prefix` with its original capitalisation. Enumerating a parent
    /// directory reports a nested mount point by name, and a guest that
    /// mounted `\SD Card\` should see `SD Card` back rather than the
    /// lower-cased form matching uses internally.
    display_prefix: String,
    host_dir: PathBuf,
    read_only: bool,
    /// Installed archives may need suffix aliases; an already laid-out device
    /// filesystem supplies exact paths, never a recursive asset search pool.
    resource_fallback: bool,
    /// Read-only mounts are a session snapshot, indexed by ASCII-folded basename.
    /// Exact lookups remain live; writable mounts never use this index.
    fallback_files: RefCell<Option<HashMap<String, Vec<PathBuf>>>>,
}

/// A child inherits mount policy and ordering, never open files or another device's root.
/// Open descriptions, attributes and quotas are shared through its handle context.
#[derive(Debug, Clone)]
pub struct VfsNamespace {
    mounts: Vec<Mount>,
}

/// The Gizmondo registration service device exposed as `REG1:`.
const REGISTRATION_SERVICE_DEVICE: &str = "reg1:";

/// RAM-backed root files, shared by all processes on one emulated device.
#[derive(Debug, Default)]
pub(crate) struct RamStore {
    files: HashMap<String, Arc<Mutex<RamFile>>>,
    dirs: HashMap<String, crate::memory_division::StoreCharge>,
}
#[derive(Debug)]
struct RamFile {
    data: RamData,
    charge: crate::memory_division::StoreCharge,
    name_bytes: u64,
    time: u64,
}
#[derive(Debug)]
enum RamData {
    Bytes(Vec<u8>),
    Shared(Arc<pocket_cpu::shared_memory::SharedMemory>),
}
impl RamData {
    fn len(&self) -> usize {
        match self {
            Self::Bytes(v) => v.len(),
            Self::Shared(m) => m.len() as usize,
        }
    }
    fn read(&self, offset: usize, out: &mut [u8]) -> bool {
        match self {
            Self::Bytes(v) => {
                out.copy_from_slice(&v[offset..offset + out.len()]);
                true
            }
            // VFS I/O and all guest CPU slices hold the device execution gate.
            Self::Shared(m) => unsafe { m.read(offset as u32, out).is_ok() },
        }
    }
    fn write(&mut self, offset: usize, input: &[u8]) -> bool {
        match self {
            Self::Bytes(v) => {
                v[offset..offset + input.len()].copy_from_slice(input);
                true
            }
            Self::Shared(m) => unsafe { m.write(offset as u32, input).is_ok() },
        }
    }
}
impl RamFile {
    fn set_len(&mut self, len: usize) -> bool {
        let old = self.data.len();
        if old == len {
            return true;
        }
        let Some(bytes) = (len as u64).checked_add(self.name_bytes) else {
            return false;
        };
        if !self.charge.resize(crate::memory_division::pages(bytes)) {
            return false;
        }
        let success = match &mut self.data {
            RamData::Bytes(data) => {
                if len > data.len() && data.try_reserve(len - data.len()).is_err() {
                    false
                } else {
                    data.resize(len, 0);
                    true
                }
            }
            RamData::Shared(_) => {
                let mut data = Vec::new();
                if data.try_reserve_exact(len).is_err() {
                    false
                } else {
                    data.resize(len, 0);
                    if self.data.read(0, &mut data[..old.min(len)]) {
                        self.data = RamData::Bytes(data);
                        true
                    } else {
                        false
                    }
                }
            }
        };
        if !success {
            self.charge
                .resize(crate::memory_division::pages(old as u64 + self.name_bytes));
            return false;
        }
        true
    }
}

#[derive(Debug)]
struct OpenRamFile {
    file: Arc<Mutex<RamFile>>,
    position: u64,
    access: Access,
    text_mode: bool,
    lease: Option<Arc<contracts::Lease>>,
    append: bool,
    for_mapping: bool,
}

static NEXT_MAS_STREAM: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(0xd3000000);

/// Cloneable open description for transfer between process namespaces.
#[derive(Clone)]
pub struct VfsObject(VfsObjectInner, Option<(u32, crate::audio::MasPlayback)>);
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum AccelerometerStream {
    Sen0,
    Acc1,
}

#[derive(Clone)]
enum VfsObjectInner {
    Console(Arc<ConsoleOpen>),
    Null(Arc<u32>),
    Bluetooth(Arc<BluetoothOpen>),
    BluetoothDriver(Arc<BluetoothDriverOpen>),
    Camera(Arc<CameraOpen>),
    Gps(Arc<GpsOpen>),
    Vibration(Arc<VibrationOpen>),
    Pal(Arc<PalOpen>),
    File(Arc<Mutex<OpenFile>>),
    Ram(Arc<Mutex<OpenRamFile>>),
    Volume(OpenVolume),
    Registration,
    HtcSensor(AccelerometerStream),
    Decoder(Arc<Mutex<Mp3DecoderState>>),
}
/// Opaque checkpoint identity; never dereferenced as a host address on restore.
#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum SnapshotObjectId {
    Shared(u64),
    Registration,
    Accelerometer(AccelerometerStream),
    Volume(PathBuf, String, bool),
}

/// Temporary reconstruction cache shared by all stopped CPUs on one device.
#[derive(Default)]
pub struct SnapshotRestoreDomain {
    restore_gate: Arc<Mutex<()>>,
    objects: HashMap<SnapshotObjectId, VfsObject>,
    ram_files: HashMap<u64, Arc<Mutex<RamFile>>>,
    consoles: HashMap<u64, crate::console::SharedConsole>,
    ram_store_loaded: bool,
    rewound_paths: std::collections::HashSet<PathBuf>,
    pending_files: contracts::SnapshotFileWrites,
}
impl SnapshotRestoreDomain {
    pub(crate) fn release_objects(&mut self) {
        self.objects.clear();
        self.ram_files.clear();
        self.consoles.clear();
    }
    pub(crate) fn attach_mas_transports(
        &mut self,
        streams: &std::collections::BTreeMap<u32, crate::audio::MasPlayback>,
    ) -> Result<(), String> {
        for object in self.objects.values_mut() {
            if let VfsObjectInner::Decoder(decoder) = &object.0 {
                let key = decoder
                    .lock()
                    .map_err(|_| "MAS decoder poisoned")?
                    .stream_key;
                object.1 = Some((
                    key,
                    streams
                        .get(&key)
                        .ok_or("missing shared MAS transport")?
                        .clone(),
                ));
            }
        }
        Ok(())
    }
    pub fn object(&self, id: &SnapshotObjectId) -> Option<VfsObject> {
        self.objects.get(id).cloned()
    }
}

impl VfsObject {
    pub fn snapshot_identity(&self) -> SnapshotObjectId {
        use SnapshotObjectId::*;
        let id = match &self.0 {
            VfsObjectInner::Console(v) => Arc::as_ptr(v) as usize,
            VfsObjectInner::Null(v) => Arc::as_ptr(v) as usize,
            VfsObjectInner::Bluetooth(v) => Arc::as_ptr(v) as usize,
            VfsObjectInner::BluetoothDriver(v) => Arc::as_ptr(v) as usize,
            VfsObjectInner::Camera(v) => Arc::as_ptr(v) as usize,
            VfsObjectInner::Gps(v) => Arc::as_ptr(v) as usize,
            VfsObjectInner::Vibration(v) => Arc::as_ptr(v) as usize,
            VfsObjectInner::Pal(v) => Arc::as_ptr(v) as usize,
            VfsObjectInner::File(v) => Arc::as_ptr(v) as usize,
            VfsObjectInner::Ram(v) => Arc::as_ptr(v) as usize,
            VfsObjectInner::Decoder(v) => Arc::as_ptr(v) as usize,
            VfsObjectInner::Registration => return Registration,
            VfsObjectInner::HtcSensor(stream) => return Accelerometer(*stream),
            VfsObjectInner::Volume(v) => {
                return Volume(v.host_dir.clone(), v.prefix.clone(), v.read_only)
            }
        };
        Shared(id as u64)
    }
    pub fn with_mas(mut self, key: u32, playback: crate::audio::MasPlayback) -> Self {
        self.1 = Some((key, playback));
        self
    }
    pub fn mas(&self) -> Option<(u32, crate::audio::MasPlayback)> {
        self.1.clone()
    }
}

pub struct ConsoleOpen {
    pub device: crate::console::SharedConsole,
    pub access: u32,
}

/// Mount-point + open-handle table.
pub struct VibrationOpen {
    pub service: crate::vibration::Service,
    pub access: u32,
    _lease: Arc<contracts::Lease>,
}
pub struct GpsOpen {
    pub device: Arc<Mutex<crate::gps::Device>>,
    pub access: u32,
    _lease: Arc<contracts::Lease>,
}
pub struct CameraOpen {
    pub device: Arc<Mutex<crate::camera::Device>>,
    pub access: u32,
    _lease: Arc<contracts::Lease>,
}
pub struct BluetoothDriverOpen {
    pub service: crate::bluetooth::Service,
    pub access: u32,
    _lease: Arc<contracts::Lease>,
}
pub struct BluetoothOpen {
    pub index: u32,
    pub registration: u32,
    pub port: Arc<crate::bluetooth::Port>,
    pub access: u32,
    _lease: Arc<contracts::Lease>,
}

/// Mount-point + open-handle table.
pub struct Vfs {
    copies: HashMap<u32, contracts::PendingCopy>,
    snapshot_metadata: contracts::MetadataSnapshot,
    snapshot_files: contracts::SnapshotFileWrites,
    snapshot_restore_domain: Option<Arc<Mutex<SnapshotRestoreDomain>>>,
    snapshot_hidden_handles: Vec<u32>,
    pub stdio_text_modes: [bool; 3],
    console_device: Option<crate::console::SharedConsole>,
    console_handles: HashMap<u32, Arc<ConsoleOpen>>,
    null_handles: HashMap<u32, Arc<u32>>,
    console_checkpoint: contracts::ConsoleSnapshot,
    pub bluetooth: crate::bluetooth::State,
    bluetooth_handles: HashMap<u32, Arc<BluetoothOpen>>,
    bluetooth_driver_handles: HashMap<u32, Arc<BluetoothDriverOpen>>,
    camera_handles: HashMap<u32, Arc<CameraOpen>>,
    gps_handles: HashMap<u32, Arc<GpsOpen>>,
    vibration_handles: HashMap<u32, Arc<VibrationOpen>>,
    pal_handles: HashMap<u32, Arc<PalOpen>>,
    pub camera_deadlines: HashMap<(usize, u32, u32), std::time::Instant>,
    mounts: Vec<Mount>,
    // Host-only metadata acceleration. A child or restored VFS starts cold.
    metadata_names: RefCell<MetadataDirectoryNames>,
    section_files: HashMap<u32, u32>,
    shared: VfsShared,
    ram: Option<crate::memory_division::MemoryDivision>,
    ram_handles: HashMap<u32, Arc<Mutex<OpenRamFile>>>,
    handles: HashMap<u32, Arc<Mutex<OpenFile>>>,
    /// Handles opened on the `MAS1:` MP3 decoder.
    decoders: HashMap<u32, Arc<Mutex<Mp3DecoderState>>>,
    /// Handles opened on a `Vol:` pseudo-file. Kept apart from
    /// `handles` because they have no backing [`File`] — a volume
    /// handle only ever reaches `DeviceIoControl` and `CloseHandle`.
    volumes: HashMap<u32, OpenVolume>,
    next_handle: u32,
    /// Handles opened on the Gizmondo registration service device.
    registration: std::collections::HashSet<u32>,
    htc_sensor_handles: HashMap<u32, AccelerometerStream>,
    /// Directory relative guest paths are resolved against.
    ///
    /// Windows CE has no per-process working directory, but Pocket PC
    /// games regularly pass `".\\*.pdb"` or a bare file name and expect
    /// the file next to their executable (Astraware's Bejeweled
    /// enumerates its PalmOS-derived `.pdb` resources that way and calls
    /// `ExitProcess(0x42)` when the search comes up empty). Point this at
    /// the module's install directory so those lookups land there.
    default_dir: String,
    /// Process-local opt-in: other games on a demo card must not inherit Colors aliases.
    colors_language_extensions: &'static [&'static str],
}

impl Default for Vfs {
    fn default() -> Self {
        Self::new()
    }
}

impl Vfs {
    pub fn new() -> Self {
        let mut vfs = Self {
            stdio_text_modes: [true; 3],
            console_device: None,
            console_checkpoint: Default::default(),
            console_handles: HashMap::new(),
            null_handles: HashMap::new(),
            bluetooth: Default::default(),
            bluetooth_handles: HashMap::new(),
            bluetooth_driver_handles: HashMap::new(),
            camera_handles: HashMap::new(),
            gps_handles: HashMap::new(),
            vibration_handles: HashMap::new(),
            pal_handles: HashMap::new(),
            camera_deadlines: HashMap::new(),
            mounts: Vec::new(),
            metadata_names: RefCell::default(),
            snapshot_files: Default::default(),
            copies: HashMap::new(),
            snapshot_metadata: Default::default(),
            snapshot_restore_domain: None,
            snapshot_hidden_handles: Vec::new(),
            section_files: HashMap::new(),
            shared: VfsShared::default(),
            ram: None,
            ram_handles: HashMap::new(),
            handles: HashMap::new(),
            volumes: HashMap::new(),
            decoders: HashMap::new(),
            next_handle: HANDLE_BASE,
            registration: std::collections::HashSet::new(),
            htc_sensor_handles: HashMap::new(),
            default_dir: "\\".to_string(),
            colors_language_extensions: &[],
        };
        vfs.bluetooth.service = vfs.bluetooth_service();
        vfs
    }

    pub fn defer_device_snapshot_files(&mut self) -> Result<(), String> {
        let domain = self
            .snapshot_restore_domain
            .as_ref()
            .ok_or("missing VFS device reconstruction domain")?;
        domain
            .lock()
            .map_err(|_| "VFS restore domain poisoned")?
            .pending_files
            .0
            .extend(std::mem::take(&mut self.snapshot_files).0);
        Ok(())
    }
    pub fn install_device_snapshot_files(
        &mut self,
        domain: &Arc<Mutex<SnapshotRestoreDomain>>,
    ) -> Result<SnapshotFileCommit, String> {
        self.snapshot_files.0.extend(
            std::mem::take(
                &mut domain
                    .lock()
                    .map_err(|_| "VFS restore domain poisoned")?
                    .pending_files,
            )
            .0,
        );
        self.install_snapshot_files()
    }
    pub fn finish_snapshot_restore(&mut self) -> Result<(), String> {
        for handle in std::mem::take(&mut self.snapshot_hidden_handles) {
            if self.is_handle(handle) && !self.close(handle) {
                return Err("could not release temporary checkpoint backing handle".into());
            }
        }
        self.snapshot_restore_domain = None;
        self.snapshot_metadata = Default::default();
        Ok(())
    }
    pub fn attach_snapshot_restore_domain(
        &mut self,
        domain: Option<Arc<Mutex<SnapshotRestoreDomain>>>,
    ) {
        self.snapshot_restore_domain = domain;
    }
    pub fn attach_ram(&mut self, ram: Option<crate::memory_division::MemoryDivision>) {
        self.ram = ram;
    }

    pub fn console_device(&self) -> Option<crate::console::SharedConsole> {
        self.console_device.clone()
    }
    pub fn ensure_console_device(&mut self) -> crate::console::SharedConsole {
        self.console_device
            .get_or_insert_with(Default::default)
            .clone()
    }
    pub fn attach_console_device(&mut self, device: crate::console::SharedConsole) {
        self.console_device = Some(device);
    }
    pub fn console_open(&self, handle: u32) -> Option<Arc<ConsoleOpen>> {
        self.console_handles.get(&handle).cloned()
    }
    pub fn is_null(&self, handle: u32) -> bool {
        self.null_handles.contains_key(&handle)
    }
    pub fn open_console_device(&mut self, access: u32) -> Result<u32, u32> {
        let h = self.next_handle;
        self.next_handle = self.next_handle.checked_add(1).ok_or(8u32)?;
        let device = self.ensure_console_device();
        self.console_handles
            .insert(h, Arc::new(ConsoleOpen { device, access }));
        Ok(h)
    }
    pub fn open_null_device(&mut self, access: u32) -> Result<u32, u32> {
        let h = self.next_handle;
        self.next_handle = self.next_handle.checked_add(1).ok_or(8u32)?;
        self.null_handles.insert(h, Arc::new(access));
        Ok(h)
    }
    /// External mounts, including read-only card/ROM overlays, always win.
    pub fn is_ram_path(&self, path: &str) -> bool {
        self.ram.is_some() && self.matching_mounts(path).is_empty()
    }
    pub fn ram_file_size(&self, path: &str) -> Option<u64> {
        if !self.is_ram_path(path) {
            return None;
        }
        let ram = self.ram.as_ref()?;
        let store = ram.files.lock().ok()?;
        let file = store
            .files
            .get(&self.normalise_guest_path(path))?
            .lock()
            .ok()?;
        Some(file.data.len() as u64)
    }
    fn ram_key(&self, path: &str) -> Option<String> {
        let path = self.normalise_guest_path(path);
        if path
            .split('/')
            .any(|part| part == ".." || part == "." || part.contains(':'))
        {
            return None;
        }
        Some(path.trim_end_matches('/').to_string())
    }
    fn open_ram(&mut self, path: &str, access: Access, create: bool) -> Option<u32> {
        let key = self.ram_key(path)?;
        if key.is_empty() {
            return None;
        }
        let ram = self.ram.as_ref()?;
        let mut store = ram.files.lock().ok()?;
        if store.dirs.contains_key(&key) {
            return None;
        }
        let file = if let Some(file) = store.files.get(&key) {
            if create && access == Access::Write && !file.lock().ok()?.set_len(0) {
                return None;
            }
            file.clone()
        } else {
            if !create || access == Access::Read {
                return None;
            }
            let parent = key.rsplit_once('/')?.0;
            if !parent.is_empty() && !store.dirs.contains_key(parent) {
                return None;
            }
            // Charge the encoded pathname and data, not a made-up disk size.
            let name_bytes = (key.encode_utf16().count() as u64 + 1) * 2;
            let charge = ram.store_charge(crate::memory_division::pages(name_bytes))?;
            let file = Arc::new(Mutex::new(RamFile {
                data: RamData::Bytes(Vec::new()),
                charge,
                name_bytes,
                time: crate::cedb::generic::modified_now(),
            }));
            store.files.insert(key, file.clone());
            file
        };
        drop(store);
        let handle = self.next_handle;
        self.next_handle += 1;
        self.ram_handles.insert(
            handle,
            Arc::new(Mutex::new(OpenRamFile {
                file,
                position: 0,
                access,
                text_mode: false,
                lease: None,
                append: false,
                for_mapping: false,
            })),
        );
        Some(handle)
    }
    pub fn read_failure_error(&self, handle: u32) -> u32 {
        if self
            .console_handles
            .get(&handle)
            .is_some_and(|c| c.access & 1 == 0)
            || self.null_handles.get(&handle).is_some_and(|a| **a & 1 == 0)
            || self.lease(handle).is_some_and(|l| l.access & 1 == 0)
        {
            5
        } else {
            30
        }
    }
    pub fn write_failure_error(&self, handle: u32) -> u32 {
        if self
            .console_handles
            .get(&handle)
            .is_some_and(|c| c.access & 2 == 0)
            || self.null_handles.get(&handle).is_some_and(|a| **a & 2 == 0)
        {
            return 5;
        }
        if let Some(lease) = self.lease(handle) {
            if lease.access & 2 == 0 {
                return 5;
            }
            let state = self.shared.0.lock().unwrap();
            if self.mapping_pinned(&lease, &state) {
                return 1224;
            }
        }

        if let Some(open) = self.ram_handles.get(&handle) {
            if open.lock().is_ok_and(|open| open.access == Access::Read) {
                return 5;
            }
            return 112; // RAM object store full
        }
        if let Some(open) = self.handles.get(&handle) {
            if open.lock().is_ok_and(|open| open.access == Access::Read) {
                return 5;
            }
        }
        if self.lease(handle).is_some_and(|l| l.volume.is_some()) {
            return 112;
        }
        29 // host backing write failed
    }
    /// SetEndOfFile acts on the shared open description, including duplicates.
    fn set_end_of_file_raw(&mut self, handle: u32) -> bool {
        if let Some(open) = self.ram_handles.get(&handle) {
            let Ok(open) = open.lock() else {
                return false;
            };
            if open.access == Access::Read {
                return false;
            }
            let Ok(len) = usize::try_from(open.position) else {
                return false;
            };
            let Ok(mut file) = open.file.lock() else {
                return false;
            };
            return file.set_len(len);
        }
        let Some(open) = self.handles.get(&handle) else {
            return false;
        };
        let Ok(mut open) = open.lock() else {
            return false;
        };
        if open.access == Access::Read {
            return false;
        }
        let Ok(position) = open.file.stream_position() else {
            return false;
        };
        open.file.set_len(position).is_ok()
    }

    /// Current guest working directory, including its trailing separator.
    pub fn default_dir(&self) -> &str {
        &self.default_dir
    }

    /// Set the directory bare / `.`-relative guest paths resolve
    /// against. Pass the directory of the running module.
    pub fn set_default_dir(&mut self, guest_dir: &str) {
        let mut d = guest_dir.replace('/', "\\");
        if !d.starts_with('\\') {
            d.insert(0, '\\');
        }
        if !d.ends_with('\\') {
            d.push('\\');
        }
        self.default_dir = d;
    }

    /// Absolute guest spelling for profile/MRU APIs. This does not resolve a
    /// host path, require the file to exist, or cross a mount through `..`.
    pub fn full_guest_path(&self, guest_path: &str) -> String {
        Self::collapse_guest_components(&self.absolute(guest_path), true).unwrap_or_default()
    }

    fn collapse_guest_components(absolute: &str, clamp_root: bool) -> Option<String> {
        let mut parts = Vec::new();
        for part in absolute.split('\\') {
            match part {
                "" | "." => {}
                ".." => {
                    if parts.pop().is_none() && !clamp_root {
                        return None;
                    }
                }
                _ => parts.push(part),
            }
        }
        Some(format!("\\{}", parts.join("\\")))
    }

    /// Stable guest-side resource identity, including relative and DOS aliases.
    /// Metadata owners must not retain a host backing path as their lookup key.
    pub fn guest_path_key(&self, path: &str) -> String {
        self.normalise_guest_path(&self.full_guest_path(path))
    }

    /// Expand a guest path to an absolute one: strip `.\` prefixes and
    /// anchor anything that is not already rooted at [`Self::default_dir`].
    fn absolute(&self, guest_path: &str) -> String {
        let mut p = guest_path.replace('/', "\\");
        let explicitly_relative = p.starts_with(".\\");
        while let Some(rest) = p.strip_prefix(".\\") {
            p = rest.to_string();
        }
        if p == "." {
            p = String::new();
        }
        if p.starts_with('\\') {
            p
        } else {
            // WinCE software also spells a mounted volume as "SD Card/..."
            // without the initial slash. Navigator probes this directory
            // through FindFirstFile before loading its HSH/QD grid indexes.
            // Keep ordinary and explicitly .-relative paths beside the module;
            // only an exact mounted prefix can name a root-relative path.
            let rooted = format!("/{}", p.replace('\\', "/").to_ascii_lowercase());
            let mounted_root = !explicitly_relative
                && self.mounts.iter().any(|mount| {
                    let root = mount.prefix.trim_end_matches('/');
                    !root.is_empty() && (rooted == root || rooted.starts_with(&mount.prefix))
                });
            if mounted_root {
                format!("\\{p}")
            } else {
                format!("{}{p}", self.default_dir)
            }
        }
    }

    /// Mount `host_dir` at `guest_prefix`. The prefix is matched
    /// case-insensitively and accepts both `\` and `/` separators.
    pub fn mount(&mut self, guest_prefix: &str, host_dir: impl Into<PathBuf>) {
        self.mount_with_options(guest_prefix, host_dir, false);
    }

    /// Mount a writable, already laid-out guest filesystem. Unlike installed
    /// archive mounts, this backing tree is not a recursive resource alias pool.
    pub fn mount_filesystem(&mut self, guest_prefix: &str, host_dir: impl Into<PathBuf>) {
        self.mount_filesystem_access(guest_prefix, host_dir.into(), false);
    }

    pub fn mount_read_only_filesystem(&mut self, guest_prefix: &str, host_dir: impl Into<PathBuf>) {
        self.mount_filesystem_access(guest_prefix, host_dir.into(), true);
    }

    fn mount_filesystem_access(&mut self, guest_prefix: &str, host_dir: PathBuf, read_only: bool) {
        self.mount_with_options(guest_prefix, host_dir, read_only);
        self.mounts
            .last_mut()
            .expect("new filesystem mount")
            .resource_fallback = false;
    }

    /// Mount a host directory as read-only guest storage.
    pub fn mount_read_only(&mut self, guest_prefix: &str, host_dir: impl Into<PathBuf>) {
        self.mount_with_options(guest_prefix, host_dir, true);
    }

    pub fn mount_save_dir(&mut self, guest_prefix: &str, host_dir: impl Into<PathBuf>) {
        let host_dir = host_dir.into();
        if let Err(error) = std::fs::create_dir_all(&host_dir) {
            log::warn!("vfs.mount_save_dir({host_dir:?}) could not create directory: {error}");
        }
        self.mount_with_options(guest_prefix, host_dir.clone(), false);
        self.restore_overlay_spelling(guest_prefix, &host_dir);
    }

    /// Mount private backing storage without exposing its host location through
    /// another mount. Existing save bytes stay in place; only the guest namespace
    /// changes. Use this for per-game documents stored inside the save directory.
    pub fn mount_isolated_save_dir(&mut self, guest_prefix: &str, host_dir: impl Into<PathBuf>) {
        self.mount_save_dir(guest_prefix, host_dir);
        self.mounts.last_mut().unwrap().isolated = true;
    }

    /// Whether a host path belongs to another mount's private backing subtree.
    fn hidden_backing(&self, mount: &Mount, path: &Path) -> bool {
        self.mounts.iter().any(|other| {
            if !other.read_only
                && path
                    .strip_prefix(&other.host_dir)
                    .ok()
                    .and_then(|path| path.components().next())
                    .is_some_and(|component| component.as_os_str() == Self::OVERLAY_DELETIONS)
            {
                return true;
            }
            other.isolated && !std::ptr::eq(mount, other) && path.starts_with(&other.host_dir)
        })
    }

    /// Recover names case-folded by older writable overlays. Only an unambiguous
    /// installed file at the same guest path supplies spelling; saved bytes win.
    /// Run before guest execution, without touching file contents or new assets.
    fn restore_overlay_spelling(&self, guest_prefix: &str, root: &Path) {
        let prefix = self.normalise_guest_path(guest_prefix);
        let prefix = format!("{}/", prefix.trim_end_matches('/'));
        let mut pending = vec![root.to_path_buf()];
        while let Some(dir) = pending.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                if kind.is_dir() {
                    pending.push(entry.path());
                    continue;
                }
                if !kind.is_file() {
                    continue;
                } // Never follow symlinks.
                let path = entry.path();
                let Ok(relative) = path.strip_prefix(root) else {
                    continue;
                };
                let guest = format!("{prefix}{}", relative.to_string_lossy().replace('\\', "/"));
                let normal = self.normalise_guest_path(&guest);
                let installed = self
                    .matching_mounts(&normal)
                    .into_iter()
                    .filter(|m| m.read_only && m.prefix == prefix)
                    .find_map(|m| self.host_path_for_mount(m, &normal).filter(|p| p.is_file()));
                let Some(installed) = installed else { continue };
                let Some(name) = installed.file_name() else {
                    continue;
                };
                let Some(parent) = installed.parent() else {
                    continue;
                };
                let Ok(lower_entries) = std::fs::read_dir(parent) else {
                    continue;
                };
                if lower_entries
                    .flatten()
                    .filter(|e| {
                        e.file_name()
                            .to_string_lossy()
                            .eq_ignore_ascii_case(&name.to_string_lossy())
                    })
                    .count()
                    != 1
                {
                    continue;
                }
                if name == entry.file_name() {
                    continue;
                }
                // Ambiguous case-colliding upper files must never be overwritten.
                let Ok(siblings) = std::fs::read_dir(&dir) else {
                    continue;
                };
                if siblings
                    .flatten()
                    .filter(|e| {
                        e.file_name()
                            .to_string_lossy()
                            .eq_ignore_ascii_case(&name.to_string_lossy())
                    })
                    .count()
                    != 1
                {
                    continue;
                }
                let destination = dir.join(name);
                if let Err(error) = std::fs::rename(&path, &destination) {
                    log::warn!("vfs: cannot restore overlay spelling {path:?}: {error}");
                }
            }
        }
    }

    fn mount_with_options(
        &mut self,
        guest_prefix: &str,
        host_dir: impl Into<PathBuf>,
        read_only: bool,
    ) {
        let mut p = guest_prefix.replace('\\', "/").to_ascii_lowercase();
        if !p.starts_with('/') {
            p.insert(0, '/');
        }
        while p.contains("//") {
            p = p.replace("//", "/");
        }
        if !p.ends_with('/') {
            p.push('/');
        }
        // The same shape with the capitalisation kept. `to_ascii_lowercase`
        // preserves byte length, so the two strings stay index-compatible
        // and a slice taken from one can be taken from the other.
        let mut display = guest_prefix.replace('\\', "/");
        if !display.starts_with('/') {
            display.insert(0, '/');
        }
        while display.contains("//") {
            display = display.replace("//", "/");
        }
        if !display.ends_with('/') {
            display.push('/');
        }
        let storage_card = matches!(p.as_str(), "/sd card/" | "/storage card/");
        self.mounts.push(Mount {
            storage_card,
            isolated: false,
            prefix: p,
            display_prefix: display,
            host_dir: host_dir.into(),
            read_only,
            resource_fallback: true,
            fallback_files: RefCell::new(None),
        });
    }

    pub fn mount_count(&self) -> usize {
        self.mounts.len()
    }

    /// Mark an explicitly mounted removable volume (including nonstandard names).
    pub fn set_storage_card(&mut self, prefix: &str, enabled: bool) {
        let p = self.normalise_guest_path(prefix);
        for mount in &mut self.mounts {
            if mount.prefix.trim_end_matches('/') == p.trim_end_matches('/') {
                mount.storage_card = enabled;
            }
        }
    }

    /// One visible name per physical card, excluding directory overlays and aliases.
    pub fn storage_cards(&self) -> Vec<String> {
        // Mount overlays may share a prefix. Enumerate each visible volume
        // once, then collapse alternate names of the same host-backed card.
        let mut visible = std::collections::BTreeMap::new();
        for mount in self.mounts.iter().filter(|m| m.storage_card) {
            visible.insert(mount.prefix.clone(), mount);
        }
        let mut seen = std::collections::HashSet::new();
        visible
            .values()
            .filter(|m| m.host_dir.is_dir())
            .filter(|m| {
                seen.insert(
                    m.host_dir
                        .canonicalize()
                        .unwrap_or_else(|_| m.host_dir.clone()),
                )
            })
            .map(|m| m.display_prefix.trim_matches(['/', '\\']).to_string())
            .collect()
    }

    /// Prefer the guest spelling used to load a file, or locate it in a
    /// mounted directory when the loader found it through a search path.
    pub fn guest_path_for_file(&self, request: &str, host: &Path) -> String {
        let requested = self.absolute(request);
        let host = host.canonicalize().unwrap_or_else(|_| host.to_path_buf());
        let resolves_to_file = |path: &str| {
            self.resolve(path)
                .and_then(|file| file.canonicalize().ok())
                .as_ref()
                == Some(&host)
        };
        if resolves_to_file(&requested) {
            return requested;
        }
        let leaf = host
            .file_name()
            .map(|name| self.absolute(&name.to_string_lossy()));
        if let Some(leaf) = leaf.filter(|path| resolves_to_file(path)) {
            return leaf;
        }
        self.mounts
            .iter()
            .find_map(|mount| {
                let root = mount.host_dir.canonicalize().ok()?;
                let relative = host.strip_prefix(root).ok()?;
                let path = format!(
                    "{}\\{}",
                    mount.display_prefix.trim_end_matches(['/', '\\']),
                    relative.to_string_lossy().replace('/', "\\")
                );
                resolves_to_file(&path).then_some(path)
            })
            .unwrap_or(requested)
    }

    pub fn mounts_snapshot(&self) -> Vec<(String, PathBuf)> {
        self.mounts
            .iter()
            .map(|m| (m.prefix.clone(), m.host_dir.clone()))
            .collect()
    }

    pub fn namespace_snapshot(&self) -> VfsNamespace {
        VfsNamespace {
            mounts: self.mounts.clone(),
        }
    }

    pub fn inherit_namespace(&mut self, namespace: &VfsNamespace) {
        self.mounts.clone_from(&namespace.mounts);
        self.metadata_names.get_mut().entries.clear();
    }

    fn normalise_guest_path(&self, guest_path: &str) -> String {
        self.spelled_guest_path(guest_path).to_ascii_lowercase()
    }

    fn spelled_guest_path(&self, guest_path: &str) -> String {
        let mut absolute = self.absolute(guest_path);
        // Resolve rooted WinCE paths before selecting the mount and its write
        // policy. Keep relative paths confined to their original mount.
        if guest_path.starts_with(['\\', '/']) && absolute.contains("\\..") {
            if let Some(path) = Self::collapse_guest_components(&absolute, false) {
                absolute = path;
            }
        }
        let mut normalised = absolute.replace('\\', "/");
        while normalised.contains("//") {
            normalised = normalised.replace("//", "/");
        }
        if normalised.starts_with('/') {
            self.expand_short_path(normalised)
        } else {
            self.expand_short_path(format!("/{normalised}"))
        }
    }

    fn expand_short_path(&self, path: String) -> String {
        // Brothers in Arms 3D constructs Progra~1/Brothe~1 itself. Expand at
        // the guest namespace boundary, before mount/overlay/share selection,
        // so CRT and Win32 callers use the same files on every host platform.
        if !path.contains('~') {
            return path;
        }
        let mut expanded = String::new();
        for component in path.split('/').skip(1) {
            let mut selected = component.to_string();
            if component.contains('~') {
                let parent = format!("{}/", expanded.to_ascii_lowercase());
                let mut names = std::collections::BTreeMap::new();
                for mount in &self.mounts {
                    // Virtual mount ancestors have no backing host directory.
                    if let Some(child) = mount.prefix.strip_prefix(&parent) {
                        if let Some(child) = child.split('/').find(|part| !part.is_empty()) {
                            names.insert(child.to_string(), child.to_string());
                        }
                    }
                    let root = mount.prefix.trim_end_matches('/');
                    let normal = parent.trim_end_matches('/');
                    if normal != root && !parent.starts_with(&mount.prefix) {
                        continue;
                    }
                    if let Some(host) = self.host_path_for_mount(mount, normal) {
                        if let Ok(entries) = std::fs::read_dir(host) {
                            for entry in entries.flatten() {
                                let name = entry.file_name().to_string_lossy().into_owned();
                                if !self.hidden_backing(mount, &entry.path()) {
                                    names.entry(name.to_ascii_lowercase()).or_insert(name);
                                }
                            }
                        }
                    }
                }
                // A real name such as PROGRA~1 always takes precedence.
                if !names.contains_key(&component.to_ascii_lowercase()) {
                    let mut candidates = names.values().filter(|name| {
                        short_name(name).is_some_and(|alias| alias.eq_ignore_ascii_case(component))
                    });
                    if let Some(name) = candidates.next() {
                        if candidates.next().is_none() {
                            selected.clone_from(name);
                        }
                    }
                }
            }
            expanded.push('/');
            expanded.push_str(&selected);
        }
        expanded
    }

    fn matching_mounts<'a>(&'a self, guest_path: &str) -> Vec<&'a Mount> {
        let normalised = self.normalise_guest_path(guest_path);
        let mut mounts: Vec<_> = self
            .mounts
            .iter()
            .filter(|mount| {
                let root = mount.prefix.trim_end_matches('/');
                normalised == root || normalised.starts_with(&mount.prefix)
            })
            .collect();
        // Saved/modified files override installed assets at the same guest
        // prefix. Specific read-only mounts still outrank broader writes.
        mounts.sort_by_key(|mount| std::cmp::Reverse((mount.prefix.len(), !mount.read_only)));
        mounts
    }

    // Store overlay deletions in a private host directory, outside the guest
    // namespace. An upper file always wins, even if a lower file is masked.
    const OVERLAY_DELETIONS: &'static str = ".pockethle-whiteouts";

    /// Host metadata directory that cannot appear as guest data.
    pub fn is_overlay_storage_component(name: &str) -> bool {
        name.eq_ignore_ascii_case(Self::OVERLAY_DELETIONS)
    }

    fn overlay_marker(mount: &Mount, normal: &str) -> Option<PathBuf> {
        use sha1::{Digest, Sha1};
        use std::fmt::Write as _;

        let prefix = normal.get(..mount.prefix.len())?;
        if !prefix.eq_ignore_ascii_case(&mount.prefix) {
            return None;
        }
        let relative = &normal[mount.prefix.len()..];
        let mut parts = Vec::new();
        for component in Path::new(relative).components() {
            match component {
                Component::Normal(part) => parts.push(part.to_str()?),
                Component::CurDir => {}
                Component::ParentDir => {
                    parts.pop()?;
                }
                _ => return None,
            }
        }
        if parts.is_empty() {
            return None;
        }
        let hash = Sha1::digest(parts.join("/").to_ascii_lowercase().as_bytes());
        let mut filename = String::with_capacity(hash.len() * 2);
        for byte in hash {
            write!(&mut filename, "{byte:02x}").unwrap();
        }
        Some(mount.host_dir.join(Self::OVERLAY_DELETIONS).join(filename))
    }

    fn overlay_marker_exists(marker: &Path) -> bool {
        marker
            .parent()
            .is_some_and(|parent| parent.symlink_metadata().is_ok_and(|meta| meta.is_dir()))
            && marker.symlink_metadata().is_ok_and(|meta| meta.is_file())
    }

    fn masked_lower_path(&self, mount: &Mount, normal: &str) -> bool {
        mount.read_only
            && self.mounts.iter().any(|upper| {
                !upper.read_only
                    && upper.prefix == mount.prefix
                    && upper
                        .host_dir
                        .join(Self::OVERLAY_DELETIONS)
                        .symlink_metadata()
                        .is_ok_and(|meta| meta.is_dir())
                    && Self::overlay_marker(upper, normal).is_some_and(|marker| {
                        marker.symlink_metadata().is_ok_and(|meta| meta.is_file())
                    })
            })
    }

    fn host_path_for_mount(&self, mount: &Mount, normalised: &str) -> Option<PathBuf> {
        self.host_path_for_mount_with(mount, normalised, &mut |_, dir, name| host_child(dir, name))
    }

    fn metadata_child(&self, mount: &Mount, dir: &Path, name: &std::ffi::OsStr) -> PathBuf {
        if mount.read_only && !mount.resource_fallback {
            self.metadata_names.borrow_mut().child(dir, name)
        } else {
            host_child(dir, name)
        }
    }

    fn host_path_for_mount_with(
        &self,
        mount: &Mount,
        normalised: &str,
        child: &mut impl FnMut(&Mount, &Path, &std::ffi::OsStr) -> PathBuf,
    ) -> Option<PathBuf> {
        let root = mount.prefix.trim_end_matches('/');
        if self.masked_lower_path(mount, normalised) {
            return None;
        }
        if normalised.eq_ignore_ascii_case(root) {
            return (!self.hidden_backing(mount, &mount.host_dir)).then(|| mount.host_dir.clone());
        }
        let rel = &normalised[mount.prefix.len()..];
        let mut p = mount.host_dir.clone();
        for comp in Path::new(rel).components() {
            match comp {
                Component::Normal(n) => {
                    let wanted = n.to_string_lossy();
                    if Self::is_overlay_storage_component(&wanted) {
                        return None;
                    }
                    p = child(mount, &p, n);
                }
                Component::CurDir => {}
                Component::ParentDir => {
                    // Chopper Fight runs from `bin/` and opens sibling resources.
                    // Allow this only while it stays inside the mounted install root.
                    if p == mount.host_dir {
                        log::warn!("vfs.resolve: refusing escape via {normalised:?}");
                        return None;
                    }
                    p.pop();
                }
                Component::RootDir | Component::Prefix(_) => {
                    log::warn!("vfs.resolve: refusing escape via {normalised:?}");
                    return None;
                }
            }
        }
        (!self.hidden_backing(mount, &p)).then_some(p)
    }

    /// Rank fallback files by matching trailing path components. A basename
    /// alone is safe only if unique; wrappers around extracted archives must
    /// not turn Fonts/font.cmf into Frontend/Font/font.cmf (Jump uses two
    /// incompatible font formats under those names).
    fn collect_fallback_files(root: &Path) -> Vec<PathBuf> {
        let mut pending = vec![(root.to_path_buf(), 0usize)];
        let mut files = Vec::new();
        while let Some((dir, depth)) = pending.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_file() {
                    files.push(path);
                } else if depth < 16 && path.is_dir() {
                    pending.push((path, depth + 1));
                }
            }
        }
        files
    }

    fn rank_fallback_files(
        &self,
        mount: &Mount,
        wanted: &[&str],
        files: &[PathBuf],
    ) -> (usize, Vec<PathBuf>) {
        let mut best = 0;
        let mut found = Vec::new();
        for path in files {
            if self.hidden_backing(mount, path) {
                continue;
            }
            let Ok(relative) = path.strip_prefix(&mount.host_dir) else {
                continue;
            };
            let score = relative
                .components()
                .rev()
                .zip(wanted.iter().rev())
                .take_while(|(component, expected)| {
                    component
                        .as_os_str()
                        .to_string_lossy()
                        .eq_ignore_ascii_case(expected)
                })
                .count();
            if score > best {
                best = score;
                found.clear();
            }
            if score != 0 && score == best && found.len() < 2 {
                found.push(path.clone());
            }
        }
        (best, found)
    }

    fn find_path_recursive(&self, mount: &Mount, wanted: &[&str]) -> (usize, Vec<PathBuf>) {
        if mount.read_only {
            let mut files = mount.fallback_files.borrow_mut();
            let index = files.get_or_insert_with(|| {
                let mut index: HashMap<String, Vec<PathBuf>> = HashMap::new();
                for path in Self::collect_fallback_files(&mount.host_dir) {
                    if let Some(name) = path.file_name() {
                        index
                            .entry(name.to_string_lossy().to_ascii_lowercase())
                            .or_default()
                            .push(path);
                    }
                }
                index
            });
            // Toy Golf probes loose resources before reading its CFL archive. On a
            // full demo card, ranking every installed asset for each missing leaf
            // costs tens of seconds. Only identical basenames can have a nonzero
            // suffix score. Keep the existing ranking/isolation/ambiguity rules
            // for that bucket, including its original filesystem traversal order.
            let candidates = wanted
                .last()
                .and_then(|name| index.get(&name.to_ascii_lowercase()))
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            self.rank_fallback_files(mount, wanted, candidates)
        } else {
            let files = Self::collect_fallback_files(&mount.host_dir);
            self.rank_fallback_files(mount, wanted, &files)
        }
    }

    /// Colors only declares English in its binary. Redirect its read-side resource
    /// lookup without editing card files; writes keep the exact guest destination.
    /// Frontends enable this only for the GZGA200015 process, at the next launch.
    pub fn set_colors_language(&mut self, language: &str) {
        self.colors_language_extensions = match language {
            "french" => &["fre", "fra"],
            "german" => &["ger", "deu"],
            "italian" => &["ita"],
            "spanish" => &["spa", "esp"],
            _ => &[],
        };
    }

    /// Translate a guest path to a host path, including the Colors read alias.
    pub fn resolve(&self, guest_path: &str) -> Option<PathBuf> {
        let english = self.resolve_original(guest_path)?;
        Some(self.resolve_language(english))
    }

    pub fn has_filesystem_mount_for(&self, guest_path: &str) -> bool {
        let path = self.spelled_guest_path(guest_path);
        self.matching_mounts(&path)
            .into_iter()
            .any(|mount| !mount.resource_fallback)
    }

    /// Locate an existing file in the exact mounted namespace. A loader must
    /// obey overlays and whiteouts without the asset suffix search.
    pub fn resolve_mounted_file(&self, guest_path: &str) -> Option<PathBuf> {
        let spelling = self.spelled_guest_path(guest_path);
        for mount in self.matching_mounts(&spelling) {
            let Some(path) = self.host_path_for_mount(mount, &spelling) else {
                continue;
            };
            match path.metadata() {
                Ok(metadata) if metadata.is_file() => {
                    let root = mount.host_dir.canonicalize().ok()?;
                    let resolved = path.canonicalize().ok()?;
                    return resolved.starts_with(root).then_some(path);
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                _ => return None,
            }
        }
        None
    }

    fn resolve_language(&self, english: PathBuf) -> PathBuf {
        if self.colors_language_extensions.is_empty()
            || !english
                .file_name()
                .is_some_and(|name| name.to_string_lossy().eq_ignore_ascii_case("bstrings.eng"))
        {
            return english;
        }
        // Stay beside the resolved English resource. Never borrow a translation
        // from another title or another Colors installation via basename fallback.
        let Some(parent) = english.parent() else {
            return english;
        };
        let Ok(entries) = std::fs::read_dir(parent) else {
            return english;
        };
        let files: Vec<_> = entries
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
            .collect();
        for extension in self.colors_language_extensions {
            let name = format!("bstrings.{extension}");
            let mut matches = files.iter().filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&name)
            });
            if let Some(found) = matches.next() {
                // Case-colliding resources are ambiguous on case-sensitive hosts.
                if matches.next().is_none() {
                    return found.path();
                }
            }
        }
        english
    }

    /// Existing files fall back through broader mounts, allowing a writable
    /// save overlay to sit above a read-only extracted game directory.
    fn resolve_original(&self, guest_path: &str) -> Option<PathBuf> {
        self.resolve_original_with(guest_path, &mut |_, dir, name| host_child(dir, name))
    }

    fn resolve_original_with(
        &self,
        guest_path: &str,
        child: &mut impl FnMut(&Mount, &Path, &std::ffi::OsStr) -> PathBuf,
    ) -> Option<PathBuf> {
        let normalised = self.normalise_guest_path(guest_path);
        let is_device_path = Path::new(&normalised)
            .file_name()
            .map(|name| name.to_string_lossy().ends_with(':'))
            .unwrap_or(false);
        if is_device_path {
            return None;
        }
        let mounts = self.matching_mounts(&normalised);
        // Exact device files participate in the merged namespace, but a broad
        // system filesystem must not alter an installed archive's suffix rules.
        let fallback_prefix_len = mounts.first().map_or(0, |mount| mount.prefix.len());
        let mut fallback = None;
        let mut known_parent = false;
        // Exhaust exact paths before considering a fallback from any mount.
        for mount in &mounts {
            let Some(path) = self.host_path_for_mount_with(mount, &normalised, child) else {
                continue;
            };
            if fallback.is_none() {
                fallback = Some(path.clone());
            }
            if path.exists() {
                return Some(path);
            }
            if mount.resource_fallback || mount.prefix.len() == fallback_prefix_len {
                known_parent |= path.parent().is_some_and(|parent| parent.is_dir());
                // Keep the previous installed-overlay directory evidence;
                // only an explicit, broader filesystem backing is excluded.
                known_parent |= path
                    .ancestors()
                    .skip(1)
                    .take_while(|parent| *parent != mount.host_dir.as_path())
                    .any(|parent| parent.is_dir());
            }
        }
        if mounts
            .iter()
            .any(|mount| self.masked_lower_path(mount, &normalised))
        {
            return fallback;
        }
        let wanted: Vec<_> = normalised
            .split('/')
            .filter(|part| !part.is_empty())
            .collect();
        let mut best = 0;
        let mut candidates = Vec::new();
        for mount in mounts.into_iter().filter(|mount| mount.resource_fallback) {
            let (score, found) = self.find_path_recursive(mount, &wanted);
            if score > best {
                best = score;
                candidates.clear();
            }
            if score != 0 && score == best {
                for path in found {
                    if !candidates.contains(&path) && candidates.len() < 2 {
                        candidates.push(path);
                    }
                }
            }
        }
        // A known directory prefix with a missing leaf must not borrow a file
        // from another game's directory merely because its basename is unique.
        // Keep suffix matches for wrapped install layouts (including Jump).
        if known_parent && best == 1 {
            log::debug!("vfs.resolve: missing file below an existing directory {normalised:?}; refusing basename substitution");
            return fallback;
        }
        if candidates.len() == 1 {
            let path = candidates.pop().unwrap();
            log::debug!("vfs.resolve: path fallback {normalised:?} -> {path:?} ({best} matching components)");
            return Some(path);
        }
        if candidates.len() > 1 {
            log::warn!("vfs.resolve: ambiguous fallback for {normalised:?}; refusing to substitute another asset");
        }
        fallback
    }

    /// List a guest directory. Returns `(name, size, is_dir)` for
    /// every entry, sorted case-insensitively by name, or `None` when
    /// the directory does not resolve to a mounted host directory.
    ///
    /// Backs `FindFirstFileW` / `FindNextFileW`, which Pocket PC games
    /// use to discover their own data files (Astraware titles enumerate
    /// `*.pdb` resource databases next to the executable).
    pub fn list_dir(&self, guest_dir: &str) -> Option<Vec<(String, u64, bool)>> {
        let normalised = self.normalise_guest_path(guest_dir);
        let mut merged = std::collections::BTreeMap::new();
        let mut ram_directory = false;
        let mut host_directory = false;
        if self.is_ram_path(guest_dir) {
            if let Some(ram) = &self.ram {
                if let Ok(store) = ram.files.lock() {
                    let key = normalised.trim_end_matches('/');
                    ram_directory = key.is_empty() || store.dirs.contains_key(key);
                    let prefix = format!("{key}/");
                    for (path, file) in &store.files {
                        if let Some(name) = path
                            .strip_prefix(&prefix)
                            .filter(|name| !name.contains('/'))
                        {
                            if let Ok(file) = file.lock() {
                                merged.insert(
                                    name.to_string(),
                                    (name.to_string(), file.data.len() as u64, false),
                                );
                            }
                        }
                    }
                    for path in store.dirs.keys() {
                        if let Some(name) = path
                            .strip_prefix(&prefix)
                            .filter(|name| !name.contains('/'))
                        {
                            merged.insert(name.to_string(), (name.to_string(), 0, true));
                        }
                    }
                }
            }
        }
        for mount in self.matching_mounts(&normalised) {
            let Some(host) = self.host_path_for_mount(mount, &normalised) else {
                continue;
            };
            let Ok(entries) = std::fs::read_dir(host) else {
                continue;
            };
            host_directory = true;
            for entry in entries.flatten() {
                if self.hidden_backing(mount, &entry.path()) {
                    continue;
                }
                let Ok(meta) = entry.metadata() else { continue };
                let name = entry.file_name().to_string_lossy().to_string();
                if Self::is_overlay_storage_component(&name)
                    || self.masked_lower_path(
                        mount,
                        &format!("{}/{}", normalised.trim_end_matches('/'), name),
                    )
                {
                    continue;
                }
                merged.entry(name.to_ascii_lowercase()).or_insert((
                    name,
                    meta.len(),
                    meta.is_dir(),
                ));
            }
        }
        // A mount point nested below this directory is a real directory to
        // the guest even though no host directory contains it. Windows CE
        // has no drive letters: a storage card *is* a directory in the
        // object-store root, so `\` must enumerate `\SD Card` or the card
        // does not exist as far as the guest is concerned. Ball Busters
        // runs from the card and watches `\` with
        // `FindFirstChangeNotificationW` to notice it being pulled; with an
        // empty root the watch could not be set up and the game sat on its
        // "SD card removed" screen.
        let dir_prefix = if normalised.ends_with('/') {
            normalised.clone()
        } else {
            format!("{normalised}/")
        };
        for mount in &self.mounts {
            let Some(rel) = mount.prefix.strip_prefix(&dir_prefix) else {
                continue;
            };
            let Some(child) = rel.split('/').find(|part| !part.is_empty()) else {
                continue;
            };
            let display = &mount.display_prefix[dir_prefix.len()..][..child.len()];
            merged
                .entry(child.to_string())
                .or_insert((display.to_string(), 0, true));
        }
        (ram_directory || host_directory || !merged.is_empty())
            .then(|| merged.into_values().collect())
    }

    /// Create a directory in the quota-managed RAM object store.
    fn create_ram_dir(&self, guest_path: &str) -> bool {
        let Some(key) = self.ram_key(guest_path) else {
            return false;
        };
        let ram = self.ram.as_ref().unwrap();
        let Ok(mut store) = ram.files.lock() else {
            return false;
        };
        if key.is_empty() {
            return true;
        }
        if store.files.contains_key(&key) {
            return false;
        }
        if store.dirs.contains_key(&key) {
            return true;
        }
        let parent = key.rsplit_once('/').map(|p| p.0).unwrap_or("");
        if !parent.is_empty() && !store.dirs.contains_key(parent) {
            return false;
        }
        let Some(charge) = ram.store_charge(crate::memory_division::pages(
            (key.encode_utf16().count() as u64 + 1) * 2,
        )) else {
            return false;
        };
        store.dirs.insert(key, charge);
        return true;
    }

    /// Remove a guest file from the writable mount that owns it.
    fn delete_file_raw(&self, guest_path: &str) -> bool {
        if self.is_ram_path(guest_path) {
            let Some(key) = self.ram_key(guest_path) else {
                return false;
            };
            let ram = self.ram.as_ref().unwrap();
            let Ok(mut store) = ram.files.lock() else {
                return false;
            };
            return store.files.remove(&key).is_some();
        }
        let normalised = self.normalise_guest_path(guest_path);
        let Some(mount) = self
            .matching_mounts(&normalised)
            .into_iter()
            .find(|mount| !mount.read_only)
        else {
            return false;
        };
        let Some(path) = self.host_path_for_mount(mount, &normalised) else {
            return false;
        };
        std::fs::remove_file(path).is_ok()
    }

    pub fn remove_ram_dir(&self, guest_path: &str) -> bool {
        if !self.is_ram_path(guest_path) {
            return false;
        }
        let Some(key) = self.ram_key(guest_path) else {
            return false;
        };
        if key.is_empty() {
            return false;
        }
        let Some(ram) = &self.ram else {
            return false;
        };
        let Ok(mut store) = ram.files.lock() else {
            return false;
        };
        let prefix = format!("{key}/");
        if store.files.keys().any(|p| p.starts_with(&prefix))
            || store.dirs.keys().any(|p| p.starts_with(&prefix))
        {
            return false;
        }
        store.dirs.remove(&key).is_some()
    }

    /// Rename a guest file within the writable mount that owns it.
    fn move_file_raw(&self, from: &str, to: &str) -> bool {
        if self.is_ram_path(from) {
            if !self.is_ram_path(to) {
                return false;
            }
            let (Some(from), Some(to)) = (self.ram_key(from), self.ram_key(to)) else {
                return false;
            };
            let ram = self.ram.as_ref().unwrap();
            let Ok(mut store) = ram.files.lock() else {
                return false;
            };
            if store.files.contains_key(&to) || store.dirs.contains_key(&to) {
                return false;
            }
            let parent = to.rsplit_once('/').map(|p| p.0).unwrap_or("");
            if !parent.is_empty() && !store.dirs.contains_key(parent) {
                return false;
            }
            let Some(file) = store.files.get(&from).cloned() else {
                return false;
            };
            {
                let Ok(mut file) = file.lock() else {
                    return false;
                };
                let name_bytes = (to.encode_utf16().count() as u64 + 1) * 2;
                let pages = crate::memory_division::pages(file.data.len() as u64 + name_bytes);
                if !file.charge.resize(pages) {
                    return false;
                }
                file.name_bytes = name_bytes;
            }
            store.files.remove(&from);
            store.files.insert(to, file);
            return true;
        }
        let from_normalised = self.normalise_guest_path(from);
        // Fold only for mount lookup. The new directory entry keeps its spelling.
        let spelling = self.spelled_guest_path(to);
        let to_normalised = spelling.to_ascii_lowercase();
        let Some(mount) = self
            .matching_mounts(&from_normalised)
            .into_iter()
            .find(|mount| !mount.read_only)
        else {
            return false;
        };
        let Some(source) = self.host_path_for_mount(mount, &from_normalised) else {
            return false;
        };
        let root = mount.prefix.trim_end_matches('/');
        if to_normalised != root && !to_normalised.starts_with(&mount.prefix) {
            return false;
        }
        let Some(destination) = self.host_path_for_mount(mount, &spelling) else {
            return false;
        };
        if destination.exists() {
            return false;
        }
        std::fs::rename(source, destination).is_ok()
    }

    /// The mount a `Vol:` pseudo-path names, if any.
    ///
    /// `\SD Card\Vol:` resolves to the mount at `\SD Card\`; the volume
    /// exists exactly when that mount does, which is what makes a failed
    /// open mean "no card in the slot" on a real device.
    fn volume_mount(&self, normalised: &str) -> Option<&Mount> {
        let parent = normalised.strip_suffix(VOLUME_SPECIAL_FILE)?;
        let root = parent.trim_end_matches('/');
        self.mounts
            .iter()
            .filter(|mount| mount.prefix.trim_end_matches('/') == root)
            .max_by_key(|mount| usize::from(!mount.read_only))
    }

    /// Open a host file behind a guest path. Returns the handle id.
    fn open_legacy(&mut self, guest_path: &str, access: Access, create: bool) -> Option<u32> {
        let normalised = self.normalise_guest_path(guest_path);
        // The MP3 decoder is a bare device name, not a path under any
        // mount, so it cannot be found by resolving against the
        // filesystem and has to be recognised first. Match on the last
        // component: CE device names are global, and normalising a
        // relative one like `MAS1:` prefixes it with the module's
        // directory (`/sd card/mas1:`).
        if normalised
            .rsplit('/')
            .next()
            .is_some_and(|leaf| leaf == MP3_DECODER_DEVICE)
        {
            let h = self.next_handle;
            self.next_handle += 1;
            log::debug!("vfs.open({guest_path:?}) -> MP3 decoder handle 0x{h:08x}");
            self.decoders.insert(
                h,
                Arc::new(Mutex::new(Mp3DecoderState {
                    stream_key: NEXT_MAS_STREAM.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
                    decoder: RawDecoder::new(),
                    callback_event: 0,
                    pending: VecDeque::new(),
                    completed_samples: 0,
                    completed_bytes: 0,
                    played_bytes: 0,
                    bytes_seen: 0,
                    encoded: Vec::new(),
                    decoded_offset: 0,
                    pcm: Vec::new(),
                    sample_rate: 0,
                    channels: 0,
                    started: false,
                    paused: false,
                    volume: 0xFFFF_FFFF,
                })),
            );
            return Some(h);
        }
        // Gizmondo titles open REG1: to query the device registration
        // service before creating their first window. HLE has no licensing
        // service, but the device must exist so the title can continue.
        if normalised.rsplit('/').next() == Some(REGISTRATION_SERVICE_DEVICE) {
            let h = self.next_handle;
            self.next_handle += 1;
            self.registration.insert(h);
            log::debug!("vfs.open({guest_path:?}) -> registration service handle 0x{h:08x}");
            return Some(h);
        }
        // A volume handle has to be checked for before the regular file
        // path: `Vol:` is not a file, so `resolve` would fall through to
        // its recursive basename search and then fail to open the result.
        if let Some(mount) = self.volume_mount(&normalised) {
            let volume = OpenVolume {
                prefix: mount.prefix.clone(),
                host_dir: mount.host_dir.clone(),
                read_only: mount.read_only,
            };
            let h = self.next_handle;
            self.next_handle += 1;
            log::debug!("vfs.open({guest_path:?}) -> volume handle 0x{h:08x} on {volume:?}");
            self.volumes.insert(h, volume);
            return Some(h);
        }
        if self.is_ram_path(guest_path) {
            return self.open_ram(guest_path, access, create);
        }
        let host_path = if matches!(access, Access::Read) {
            self.resolve(guest_path)?
        } else {
            let mount = self
                .matching_mounts(&normalised)
                .into_iter()
                .find(|mount| !mount.read_only)?;
            let path = self.host_path_for_mount(mount, &normalised)?;
            if create {
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent).ok();
                }
            }
            path
        };
        let mut opts = OpenOptions::new();
        match access {
            Access::Read => {
                opts.read(true);
            }
            Access::Write => {
                opts.write(true);
                if create {
                    opts.create(true).truncate(true);
                }
            }
            Access::ReadWrite => {
                opts.read(true).write(true);
                if create {
                    opts.create(true);
                }
            }
        }
        if create {
            if let Some(parent) = host_path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
        }
        let file = match opts.open(&host_path) {
            Ok(f) => f,
            Err(e) => {
                log::trace!("vfs.open({guest_path:?}) -> host {host_path:?} failed: {e}");
                return None;
            }
        };
        let h = self.next_handle;
        self.next_handle += 1;
        self.handles.insert(
            h,
            Arc::new(Mutex::new(OpenFile {
                host_path,
                access,
                file,
                stdio_reader: None,
                text_mode: false,
                lease: None,
                append: false,
                for_mapping: false,
            })),
        );
        Some(h)
    }

    pub fn read(&mut self, handle: u32, buf: &mut [u8]) -> Option<usize> {
        if let Some(access) = self.null_handles.get(&handle) {
            return (**access & 1 != 0).then_some(0);
        }
        if let Some(open) = self.ram_handles.get(&handle) {
            let mut open = open.lock().ok()?;
            if open.access == Access::Write
                || open.lease.as_ref().is_some_and(|l| l.access & 1 == 0)
            {
                return None;
            }
            let n = {
                let file = open.file.lock().ok()?;
                let start = usize::try_from(open.position).ok()?.min(file.data.len());
                let n = buf.len().min(file.data.len() - start);
                if !file.data.read(start, &mut buf[..n]) {
                    return None;
                }
                n
            };
            open.position += n as u64;
            return Some(n);
        }
        if self.registration.contains(&handle) {
            buf.fill(0);
            return Some(0);
        }
        let mut of = self.handles.get(&handle)?.lock().ok()?;
        if of.lease.as_ref().is_some_and(|l| l.access & 1 == 0) {
            return None;
        }
        of.sync_stdio().ok()?;
        of.file.read(buf).ok()
    }

    /// CRT reads have bounded read-ahead, unlike byte-exact Win32 ReadFile.
    /// Parsers using fread(1) and feof for each character otherwise lose the
    /// buffering provided by the CE CRT at every emulated API boundary.
    pub fn read_stdio(&mut self, handle: u32, buf: &mut [u8]) -> Option<usize> {
        let Some(open) = self.handles.get(&handle) else {
            return self.read(handle, buf);
        };
        let mut open = open.lock().ok()?;
        if open
            .lease
            .as_ref()
            .is_some_and(|lease| lease.access & 1 == 0)
        {
            return None;
        }
        if buf.is_empty() {
            return Some(0);
        }
        // Mapped bytes can change outside the stream APIs. Keep that path
        // unbuffered rather than retaining stale data beside a writable view.
        if open.for_mapping
            || open
                .lease
                .as_ref()
                .is_some_and(|lease| lease.mapped.load(std::sync::atomic::Ordering::Relaxed) != 0)
        {
            open.sync_stdio().ok()?;
            return open.file.read(buf).ok();
        }
        if open.stdio_reader.is_none() {
            // Buffering is optional if the host cannot allocate a duplicate
            // descriptor; an already open readable file must remain usable.
            let Ok(file) = open.file.try_clone() else {
                return open.file.read(buf).ok();
            };
            open.stdio_reader = Some(BufReader::with_capacity(16 * 1024, file));
        }
        let reader = open.stdio_reader.as_mut()?;
        let mut total = 0;
        // A buffered tail can be shorter than the caller's request without
        // reaching EOF. fread must continue into the next buffer in that case.
        while total < buf.len() {
            match reader.read(&mut buf[total..]) {
                Ok(0) => break,
                Ok(count) => total += count,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) if total == 0 => return None,
                Err(_) => break,
            }
        }
        Some(total)
    }

    /// Unconsumed CRT bytes prove that EOF has not been reached without a
    /// host metadata/position query. Empty buffers retain the live-file check.
    pub fn has_stdio_read_ahead(&self, handle: u32) -> bool {
        self.handles.get(&handle).is_some_and(|open| {
            open.lock().is_ok_and(|open| {
                open.stdio_reader
                    .as_ref()
                    .is_some_and(|reader| !reader.buffer().is_empty())
            })
        })
    }

    fn write_raw(&mut self, handle: u32, buf: &[u8]) -> Option<usize> {
        if let Some(access) = self.null_handles.get(&handle) {
            return (**access & 2 != 0).then_some(buf.len());
        }
        if let Some(open) = self.ram_handles.get(&handle) {
            let mut open = open.lock().ok()?;
            if open.access == Access::Read {
                return None;
            }
            if buf.is_empty() {
                return Some(0);
            }
            if open.append {
                let end = open.file.lock().ok()?.data.len() as u64;
                open.position = end;
            }
            let start = usize::try_from(open.position).ok()?;
            let end = start.checked_add(buf.len())?;
            {
                let mut file = open.file.lock().ok()?;
                if end > file.data.len() && !file.set_len(end) {
                    return None;
                }
                if !file.data.write(start, buf) {
                    return None;
                }
            }
            open.position = end as u64;
            return Some(buf.len());
        }
        if self.registration.contains(&handle) {
            return Some(buf.len());
        }
        let mut of = self.handles.get(&handle)?.lock().ok()?;
        of.sync_stdio().ok()?;
        if of.append {
            of.file.seek(SeekFrom::End(0)).ok()?;
        }
        of.file.write(buf).ok()
    }

    pub fn size(&mut self, handle: u32) -> Option<u64> {
        if let Some(open) = self.ram_handles.get(&handle) {
            return Some(open.lock().ok()?.file.lock().ok()?.data.len() as u64);
        }
        let of = self.handles.get(&handle)?.lock().ok()?;
        of.file.metadata().ok().map(|m| m.len())
    }

    /// Query the logical cursor without discarding CRT read-ahead.
    pub fn position(&mut self, handle: u32) -> Option<u64> {
        if let Some(open) = self.ram_handles.get(&handle) {
            return Some(open.lock().ok()?.position);
        }
        let mut open = self.handles.get(&handle)?.lock().ok()?;
        if let Some(reader) = open.stdio_reader.as_mut() {
            reader.stream_position().ok()
        } else {
            open.file.stream_position().ok()
        }
    }

    pub fn seek(&mut self, handle: u32, offset: i64, whence: SeekKind) -> Option<u64> {
        if let Some(open) = self.ram_handles.get(&handle) {
            let mut open = open.lock().ok()?;
            let base = match whence {
                SeekKind::Begin => 0,
                SeekKind::Current => open.position as i128,
                SeekKind::End => open.file.lock().ok()?.data.len() as i128,
            };
            let position = base + offset as i128;
            if !(0..=u64::MAX as i128).contains(&position) {
                return None;
            }
            open.position = position as u64;
            return Some(open.position);
        }
        let mut of = self.handles.get(&handle)?.lock().ok()?;
        // Explicit repositioning also discards stale input after another
        // stream/handle has updated the file, including a zero-distance seek.
        of.sync_stdio().ok()?;
        let from = match whence {
            SeekKind::Begin => SeekFrom::Start(u64::try_from(offset).ok()?),
            SeekKind::Current => SeekFrom::Current(offset),
            SeekKind::End => SeekFrom::End(offset),
        };
        of.file.seek(from).ok()
    }

    pub fn flush(&mut self, handle: u32) -> std::io::Result<()> {
        if self.console_handles.contains_key(&handle) || self.null_handles.contains_key(&handle) {
            return Ok(());
        }
        if self.ram_handles.contains_key(&handle) {
            return Ok(());
        }
        let file = self.handles.get(&handle).ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid handle")
        })?;
        let mut file = file
            .lock()
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::Other, "file lock poisoned"))?;
        file.sync_stdio()?;
        file.file.flush()
    }

    /// An opaque shared open description, retaining seek/access/device state.
    pub fn export_handle(&self, handle: u32) -> Option<VfsObject> {
        if let Some(console) = self.console_handles.get(&handle) {
            return Some(VfsObject(VfsObjectInner::Console(console.clone()), None));
        }
        if let Some(access) = self.null_handles.get(&handle) {
            return Some(VfsObject(VfsObjectInner::Null(access.clone()), None));
        }
        if let Some(stream) = self.htc_sensor_stream(handle) {
            return Some(VfsObject(VfsObjectInner::HtcSensor(stream), None));
        }
        if let Some(driver) = self.bluetooth_driver_handles.get(&handle) {
            return Some(VfsObject(
                VfsObjectInner::BluetoothDriver(driver.clone()),
                None,
            ));
        }
        if let Some(v) = self.vibration_handles.get(&handle) {
            return Some(VfsObject(VfsObjectInner::Vibration(v.clone()), None));
        }
        if let Some(lease) = self.pal_handles.get(&handle) {
            return Some(VfsObject(VfsObjectInner::Pal(lease.clone()), None));
        }
        if let Some(gps) = self.gps_handles.get(&handle) {
            return Some(VfsObject(VfsObjectInner::Gps(gps.clone()), None));
        }
        if let Some(camera) = self.camera_handles.get(&handle) {
            return Some(VfsObject(VfsObjectInner::Camera(camera.clone()), None));
        }
        if let Some(port) = self.bluetooth_handles.get(&handle) {
            return Some(VfsObject(VfsObjectInner::Bluetooth(port.clone()), None));
        }
        if let Some(file) = self.ram_handles.get(&handle) {
            return Some(VfsObject(VfsObjectInner::Ram(file.clone()), None));
        }
        if let Some(file) = self.handles.get(&handle) {
            return Some(VfsObject(VfsObjectInner::File(file.clone()), None));
        }
        if let Some(volume) = self.volumes.get(&handle) {
            return Some(VfsObject(VfsObjectInner::Volume(volume.clone()), None));
        }
        if let Some(decoder) = self.decoders.get(&handle) {
            return Some(VfsObject(VfsObjectInner::Decoder(decoder.clone()), None));
        }
        self.registration
            .contains(&handle)
            .then_some(VfsObject(VfsObjectInner::Registration, None))
    }
    pub fn import_handle(&mut self, handle: u32, object: VfsObject) -> bool {
        if self.is_handle(handle) {
            return false;
        }
        match object.0 {
            VfsObjectInner::Console(console) => {
                self.console_handles.insert(handle, console);
            }
            VfsObjectInner::Null(access) => {
                self.null_handles.insert(handle, access);
            }
            VfsObjectInner::BluetoothDriver(driver) => {
                self.bluetooth_driver_handles.insert(handle, driver);
            }
            VfsObjectInner::Vibration(v) => {
                self.vibration_handles.insert(handle, v);
            }
            VfsObjectInner::Pal(lease) => {
                self.pal_handles.insert(handle, lease);
            }
            VfsObjectInner::Gps(gps) => {
                self.gps_handles.insert(handle, gps);
            }
            VfsObjectInner::Camera(camera) => {
                self.camera_handles.insert(handle, camera);
            }
            VfsObjectInner::Bluetooth(port) => {
                self.bluetooth_handles.insert(handle, port);
            }
            VfsObjectInner::Ram(file) => {
                self.ram_handles.insert(handle, file);
            }
            VfsObjectInner::File(file) => {
                self.handles.insert(handle, file);
            }
            VfsObjectInner::Volume(volume) => {
                self.volumes.insert(handle, volume);
            }
            VfsObjectInner::Decoder(decoder) => {
                self.decoders.insert(handle, decoder);
            }
            VfsObjectInner::HtcSensor(stream) => {
                self.htc_sensor_handles.insert(handle, stream);
            }
            VfsObjectInner::Registration => {
                self.registration.insert(handle);
            }
        }
        true
    }
    pub fn is_handle(&self, handle: u32) -> bool {
        self.console_handles.contains_key(&handle)
            || self.null_handles.contains_key(&handle)
            || self.vibration_handles.contains_key(&handle)
            || self.pal_handles.contains_key(&handle)
            || self.gps_handles.contains_key(&handle)
            || self.camera_handles.contains_key(&handle)
            || self.bluetooth_handles.contains_key(&handle)
            || self.bluetooth_driver_handles.contains_key(&handle)
            || self.is_open(handle)
            || self.volumes.contains_key(&handle)
            || self.decoders.contains_key(&handle)
            || self.registration.contains(&handle)
            || self.is_htc_sensor(handle)
    }
    pub fn vibration_open(&self, handle: u32) -> Option<Arc<VibrationOpen>> {
        self.vibration_handles.get(&handle).cloned()
    }

    pub fn pal_open(&self, handle: u32) -> Option<Arc<PalOpen>> {
        self.pal_handles.get(&handle).cloned()
    }
    pub fn gps_open(&self, handle: u32) -> Option<Arc<GpsOpen>> {
        self.gps_handles.get(&handle).cloned()
    }
    pub fn camera_open(&self, handle: u32) -> Option<Arc<CameraOpen>> {
        self.camera_handles.get(&handle).cloned()
    }
    pub fn bluetooth_driver_open(&self, handle: u32) -> Option<Arc<BluetoothDriverOpen>> {
        self.bluetooth_driver_handles.get(&handle).cloned()
    }
    pub fn bluetooth_open(&self, handle: u32) -> Option<Arc<BluetoothOpen>> {
        self.bluetooth_handles.get(&handle).cloned()
    }
    pub fn set_bluetooth_service(&mut self, service: crate::bluetooth::Service) {
        self.set_shared_bluetooth_service(service.clone());
        self.bluetooth.service = service;
    }
    pub fn open_handles(&self) -> Vec<u32> {
        self.handles
            .keys()
            .chain(self.console_handles.keys())
            .chain(self.null_handles.keys())
            .chain(self.vibration_handles.keys())
            .chain(self.pal_handles.keys())
            .chain(self.gps_handles.keys())
            .chain(self.camera_handles.keys())
            .chain(self.bluetooth_handles.keys())
            .chain(self.bluetooth_driver_handles.keys())
            .chain(self.ram_handles.keys())
            .chain(self.volumes.keys())
            .chain(self.decoders.keys())
            .chain(self.registration.iter())
            .chain(self.htc_sensor_handles.keys())
            .copied()
            .collect()
    }
    pub fn duplicate_file(&mut self, source: u32, target: u32) -> bool {
        let Some(object) = self.export_handle(source) else {
            return false;
        };
        self.import_handle(target, object)
    }

    pub fn close(&mut self, handle: u32) -> bool {
        self.console_handles.remove(&handle).is_some()
            || self.null_handles.remove(&handle).is_some()
            || self.vibration_handles.remove(&handle).is_some()
            || self.pal_handles.remove(&handle).is_some()
            || self.gps_handles.remove(&handle).is_some()
            || self.camera_handles.remove(&handle).is_some()
            || self.bluetooth_handles.remove(&handle).is_some()
            || self.bluetooth_driver_handles.remove(&handle).is_some()
            || self.ram_handles.remove(&handle).is_some()
            || self.handles.remove(&handle).is_some()
            || self.volumes.remove(&handle).is_some()
            || self.decoders.remove(&handle).is_some()
            || self.registration.remove(&handle)
            || self.htc_sensor_handles.remove(&handle).is_some()
    }

    /// Flush and close every open handle, returning how many were closed.
    ///
    /// This backs the CRT's `_fcloseall`. The handle table does not
    /// separate CRT streams from Win32 `CreateFile` handles, so this
    /// closes both — which is what the process teardown this runs as part
    /// of would do anyway: CeGCC's `crt3.c` calls `_fcloseall` on its way
    /// into `ExitProcess`, and nothing reads a handle after that.
    pub fn close_all(&mut self) -> usize {
        self.retire_copies(|_| true);
        for of in self.handles.values_mut() {
            if let Ok(mut file) = of.lock() {
                let _ = file.file.flush();
            }
        }
        let n = self.handles.len() + self.ram_handles.len();
        self.console_handles.clear();
        self.null_handles.clear();
        self.ram_handles.clear();
        self.handles.clear();
        self.volumes.clear();
        self.decoders.clear();
        self.registration.clear();
        self.htc_sensor_handles.clear();
        self.bluetooth_handles.clear();
        self.bluetooth_driver_handles.clear();
        self.camera_handles.clear();
        self.gps_handles.clear();
        self.vibration_handles.clear();
        self.pal_handles.clear();
        self.camera_deadlines.clear();
        self.bluetooth.lookups.clear();
        self.bluetooth.clear_discovery_aliases();
        self.bluetooth.writes.clear();
        self.bluetooth.sockets.clear();
        self.bluetooth.socket_deadlines.clear();
        self.bluetooth.startups = 0;
        n
    }

    /// Mark a handle as a CRT stream opened in text mode. The stdio
    /// readers use this to apply CRLF -> LF translation the way the real
    /// CRT does; see `crt_fgetws` in `pocket-winceapi`.
    pub fn mark_text_mode(&mut self, handle: u32) {
        if let Some(of) = self.ram_handles.get(&handle) {
            if let Ok(mut file) = of.lock() {
                file.text_mode = true;
            }
        }
        if let Some(of) = self.handles.get(&handle) {
            if let Ok(mut file) = of.lock() {
                file.text_mode = true;
            }
        }
    }

    /// Change the translation mode of an existing CRT stream, retaining its position.
    pub fn set_text_mode(&mut self, handle: u32, text: bool) -> Option<bool> {
        if let Some(file) = self.ram_handles.get(&handle) {
            let mut file = file.lock().ok()?;
            return Some(std::mem::replace(&mut file.text_mode, text));
        }
        let mut file = self.handles.get(&handle)?.lock().ok()?;
        Some(std::mem::replace(&mut file.text_mode, text))
    }

    /// Whether a handle was opened by `fopen`/`_wfopen` in text mode
    /// (no `b` in the mode string). Non-stdio handles are binary.
    pub fn is_text_mode(&self, handle: u32) -> bool {
        self.ram_handles
            .get(&handle)
            .is_some_and(|of| of.lock().is_ok_and(|file| file.text_mode))
            || self
                .handles
                .get(&handle)
                .is_some_and(|of| of.lock().is_ok_and(|file| file.text_mode))
    }

    pub fn is_open(&self, handle: u32) -> bool {
        self.ram_handles.contains_key(&handle) || self.handles.contains_key(&handle)
    }

    pub fn open_htc_sensor(&mut self, stream: AccelerometerStream) -> Option<u32> {
        let handle = self.next_handle;
        self.next_handle = handle.checked_add(1)?;
        self.htc_sensor_handles.insert(handle, stream);
        Some(handle)
    }

    pub fn is_htc_sensor(&self, handle: u32) -> bool {
        self.htc_sensor_handles.contains_key(&handle)
    }

    pub fn htc_sensor_stream(&self, handle: u32) -> Option<AccelerometerStream> {
        self.htc_sensor_handles.get(&handle).copied()
    }

    /// Whether `handle` came from opening the Gizmondo registration service.
    pub fn is_registration_service(&self, handle: u32) -> bool {
        self.registration.contains(&handle)
    }

    /// The volume a handle was opened on, when it came from a `Vol:`
    /// pseudo-path. `None` for regular files, which is what lets
    /// `DeviceIoControl` tell a storage query from a nonsense one.
    pub fn volume(&self, handle: u32) -> Option<&OpenVolume> {
        self.volumes.get(&handle)
    }

    /// Identity of the original removable medium beneath a writable overlay.
    /// The overlay holds saves, not a replacement physical SD card. Derive
    /// this from existing mounts so open-volume snapshots need no new fields.
    pub fn volume_backing_serial(&self, handle: u32) -> Option<u32> {
        let volume = self.volume(handle)?;
        let Some(lower) = self
            .mounts
            .iter()
            .find(|m| m.storage_card && m.read_only && m.prefix == volume.prefix)
        else {
            return Some(volume.serial());
        };
        Some(
            OpenVolume {
                prefix: lower.prefix.clone(),
                host_dir: lower.host_dir.clone(),
                read_only: lower.read_only,
            }
            .serial(),
        )
    }

    /// Whether `handle` came from opening the `MAS1:` MP3 decoder.
    pub fn is_mp3_decoder(&self, handle: u32) -> bool {
        self.decoders.contains_key(&handle)
    }

    pub fn feed_mp3_decoder_data(&mut self, handle: u32, data: &[u8]) -> Option<u64> {
        let decoder = self.decoders.get(&handle)?;
        let mut guard = decoder.lock().ok()?;
        let state = &mut *guard;
        state.bytes_seen = state.bytes_seen.saturating_add(data.len() as u64);
        state.encoded.extend_from_slice(data);
        // Preserve the decoder reservoir/filter history and incomplete frame tail
        // across 32 KB writes. Recreating DecoderOwned per chunk loses both.
        let mut scratch = [0i16; MAX_SAMPLES_PER_FRAME];
        let mut decoded_any = false;
        loop {
            let tail = &state.encoded[state.decoded_offset..];
            if tail.len() < 4 {
                break;
            }
            if tail.starts_with(b"ID3") {
                if tail.len() < 10 {
                    break;
                }
                let size = tail[6..10]
                    .iter()
                    .fold(0usize, |n, &b| (n << 7) | (b & 0x7f) as usize);
                let total = 10
                    + size
                    + if tail[3] == 4 && tail[5] & 0x10 != 0 {
                        10
                    } else {
                        0
                    };
                if tail.len() < total {
                    break;
                }
                state.decoded_offset += total;
                continue;
            }
            let Some(frame_bytes) = mp3_frame_bytes(tail) else {
                state.decoded_offset += 1;
                continue;
            };
            if tail.len() < frame_bytes {
                break;
            }
            if let Some((frame, _)) = state.decoder.next(&tail[..frame_bytes], &mut scratch) {
                if let Frame::Audio(audio) = frame {
                    if state.sample_rate == 0 {
                        state.sample_rate = audio.sample_rate();
                        state.channels = audio.channels();
                    }
                    state.pcm.extend_from_slice(audio.samples());
                    decoded_any = true;
                }
            }
            state.decoded_offset += frame_bytes;
        }
        if state.decoded_offset > 0 {
            let consumed = state.decoded_offset;
            state.encoded.drain(..consumed);
            state.decoded_offset = 0;
        }
        state.started |= decoded_any;
        Some(state.bytes_seen)
    }

    pub fn feed_mp3_decoder(&mut self, handle: u32, len: u64) -> Option<u64> {
        let decoder = self.decoders.get(&handle)?;
        let mut guard = decoder.lock().ok()?;
        let state = &mut *guard;
        state.bytes_seen = state.bytes_seen.saturating_add(len);
        Some(state.bytes_seen)
    }

    pub fn mp3_decoder_handles(&self) -> Vec<u32> {
        let mut seen = std::collections::HashSet::new();
        self.decoders
            .iter()
            .filter_map(|(&handle, state)| {
                seen.insert(state.lock().unwrap().stream_key)
                    .then_some(handle)
            })
            .collect()
    }
    pub fn mp3_stream_key(&self, handle: u32) -> u32 {
        self.decoders
            .get(&handle)
            .map(|v| v.lock().unwrap().stream_key)
            .unwrap_or(handle)
    }

    pub fn mp3_callback_event(&self, handle: u32) -> u32 {
        self.decoders
            .get(&handle)
            .map(|v| v.lock().unwrap().callback_event)
            .unwrap_or(0)
    }

    pub fn start_mp3_decoder(&mut self, handle: u32, callback_event: u32) {
        self.stop_mp3_decoder(handle);
        if let Some(decoder) = self.decoders.get(&handle) {
            let mut guard = decoder.lock().unwrap();
            let v = &mut *guard;
            v.callback_event = callback_event;
            v.started = true;
        }
    }

    pub fn queue_mp3_buffer(&mut self, handle: u32, end_samples: u64) {
        if let Some(decoder) = self.decoders.get(&handle) {
            let mut guard = decoder.lock().unwrap();
            let v = &mut *guard;
            let bytes_seen = v.bytes_seen;
            v.pending.push_back((end_samples, bytes_seen));
        }
    }

    /// Driver buffer swaps are driven by consumed PCM, not submission time.
    pub fn service_mp3_decoder(&mut self, handle: u32, cursor: u64) -> Option<(u32, usize)> {
        let decoder = self.decoders.get(&handle)?;
        let mut guard = decoder.lock().ok()?;
        let v = &mut *guard;
        if !v.started || v.paused {
            return None;
        }
        let mut completed = 0;
        while let Some(&(end_samples, end_bytes)) = v.pending.front() {
            if cursor < end_samples {
                break;
            }
            v.pending.pop_front();
            v.completed_samples = end_samples;
            v.completed_bytes = end_bytes;
            completed += 1;
        }
        v.played_bytes = v.completed_bytes;
        if let Some(&(end_samples, end_bytes)) = v.pending.front() {
            let length = end_samples.saturating_sub(v.completed_samples);
            if length > 0 {
                v.played_bytes += (end_bytes - v.completed_bytes)
                    .saturating_mul(cursor.saturating_sub(v.completed_samples).min(length))
                    / length;
            }
        }
        if completed > 0 {
            Some((v.callback_event, completed))
        } else {
            None
        }
    }

    pub fn stop_mp3_decoder(&mut self, handle: u32) {
        if let Some(decoder) = self.decoders.get(&handle) {
            let mut guard = decoder.lock().unwrap();
            let v = &mut *guard;
            v.decoder = RawDecoder::new();
            v.encoded.clear();
            v.decoded_offset = 0;
            v.bytes_seen = 0;
            v.sample_rate = 0;
            v.channels = 0;
            v.started = false;
            v.paused = false;
            v.pcm.clear();
            v.pending.clear();
            v.completed_samples = 0;
            v.completed_bytes = 0;
            v.played_bytes = 0;
        }
    }

    pub fn mp3_decoder_paused(&self, handle: u32) -> bool {
        self.decoders
            .get(&handle)
            .map(|v| v.lock().unwrap().paused)
            .unwrap_or(false)
    }

    pub fn pause_mp3_decoder(&mut self, handle: u32, paused: bool) {
        if let Some(decoder) = self.decoders.get(&handle) {
            let mut guard = decoder.lock().unwrap();
            let state = &mut *guard;
            state.paused = paused;
        }
    }

    pub fn set_mp3_decoder_volume(&mut self, handle: u32, volume: u32) {
        if let Some(decoder) = self.decoders.get(&handle) {
            let mut guard = decoder.lock().unwrap();
            let state = &mut *guard;
            state.volume = volume;
        }
    }

    pub fn mp3_decoder_reply(&self, handle: u32, code: u32, len: usize) -> Vec<u8> {
        let Some(decoder) = self.decoders.get(&handle) else {
            return vec![0; len];
        };
        let state = decoder.lock().unwrap();
        let value = if code == 0x001d_1030 {
            1
        } else if code == 0x001d_1010 {
            if state.paused {
                5
            } else if state.started && state.pending.is_empty() {
                7 // MASG_DONE, per OEMINC.H
            } else if state.started {
                4
            } else {
                0
            }
        } else if code == 0x001d_1018 {
            state.played_bytes.min(u32::MAX as u64) as u32
        } else if code == 0x001d_1020 {
            state.volume
        } else {
            0
        };
        let mut reply = vec![0; len];
        if len >= 4 {
            reply[..4].copy_from_slice(&value.to_le_bytes());
        }
        reply
    }

    pub fn take_mp3_decoder_pcm(&mut self, handle: u32) -> Option<(u32, u16, Vec<i16>)> {
        let decoder = self.decoders.get(&handle)?;
        let mut guard = decoder.lock().ok()?;
        let state = &mut *guard;
        if state.pcm.is_empty() || state.sample_rate == 0 || state.channels == 0 {
            return None;
        }
        Some((
            state.sample_rate,
            state.channels,
            std::mem::take(&mut state.pcm),
        ))
    }
}

#[derive(Debug, Clone, Copy)]
pub enum SeekKind {
    Begin,
    Current,
    End,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_language_redirects_reads_and_preserves_original_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("bstrings.eng"), b"english").unwrap();
        for (language, extension) in [
            ("french", "fre"),
            ("german", "ger"),
            ("italian", "ita"),
            ("spanish", "spa"),
        ] {
            std::fs::write(dir.path().join(format!("BSTRINGS.{extension}")), language).unwrap();
        }
        let mut vfs = Vfs::new();
        vfs.mount("/card/", dir.path());
        vfs.set_default_dir("/card/");
        for language in [
            "french", "german", "italian", "spanish", "english", "unknown",
        ] {
            vfs.set_colors_language(language);
            let h = vfs.open("BSTRINGS.ENG", Access::Read, false).unwrap();
            let expected = if language == "unknown" {
                "english"
            } else {
                language
            };
            assert_eq!(vfs.size(h), Some(expected.len() as u64));
            let mut buffer = vec![0; expected.len()];
            assert_eq!(vfs.read(h, &mut buffer), Some(expected.len()));
            assert_eq!(buffer, expected.as_bytes());
            assert!(vfs.close(h));
        }
        vfs.set_colors_language("french");
        let h = vfs.open("bstrings.eng", Access::Write, false).unwrap();
        assert_eq!(vfs.write(h, b"ENGLISH"), Some(7));
        assert!(vfs.close(h));
        assert_eq!(
            std::fs::read(dir.path().join("bstrings.eng")).unwrap(),
            b"ENGLISH"
        );
        assert_eq!(
            std::fs::read(dir.path().join("BSTRINGS.fre")).unwrap(),
            b"french"
        );
    }

    #[test]
    fn colors_language_missing_translation_falls_back_without_crossing_directories() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("other")).unwrap();
        let english = dir.path().join("bstrings.eng");
        std::fs::write(&english, b"english").unwrap();
        std::fs::write(dir.path().join("other/bstrings.fre"), b"other").unwrap();
        let mut vfs = Vfs::new();
        vfs.mount_read_only("/card/", dir.path());
        vfs.set_colors_language("french");
        assert_eq!(vfs.resolve("/card/bstrings.eng"), Some(english.clone()));
        let h = vfs.open("/card/bstrings.eng", Access::Read, false).unwrap();
        let mut buffer = [0; 7];
        assert_eq!(vfs.read(h, &mut buffer), Some(7));
        assert_eq!(&buffer, b"english");
        assert!(vfs.close(h));
        // Installing a translation becomes visible without changing the card's English file.
        let french = dir.path().join("bstrings.fre");
        std::fs::write(&french, b"french").unwrap();
        assert_eq!(vfs.resolve("/card/bstrings.eng"), Some(french));
        let mut other_game = Vfs::new();
        other_game.mount_read_only("/card/", dir.path());
        other_game.attach_shared_context(vfs.shared_context());
        assert_eq!(other_game.resolve("/card/bstrings.eng"), Some(english));
    }

    #[cfg(unix)]
    #[test]
    fn colors_language_ambiguous_case_falls_back_to_english() {
        let dir = tempfile::tempdir().unwrap();
        let english = dir.path().join("bstrings.eng");
        std::fs::write(&english, b"english").unwrap();
        std::fs::write(dir.path().join("bstrings.fre"), b"first").unwrap();
        std::fs::write(dir.path().join("BSTRINGS.FRE"), b"second").unwrap();
        let mut vfs = Vfs::new();
        vfs.mount_read_only("/card/", dir.path());
        vfs.set_colors_language("french");
        assert_eq!(vfs.resolve("/card/bstrings.eng"), Some(english));
    }

    #[test]
    fn memory_division_ram_files_share_capacity_and_preserve_failed_writes() {
        let ram = crate::memory_division::MemoryDivision::new(64 * 4096, 8).unwrap();
        let mut parent = Vfs::new();
        parent.attach_ram(Some(ram.clone()));
        assert!(parent.create_dir("/temp"));
        let h = parent.open("/temp/test", Access::ReadWrite, true).unwrap();
        assert_eq!(parent.write(h, b"hello"), Some(5));
        assert!(parent.duplicate_file(h, 0xd2000000));
        assert_eq!(parent.seek(0xd2000000, 0, SeekKind::Begin), Some(0));
        let mut child = Vfs::new();
        child.attach_ram(Some(ram.clone()));
        child.attach_shared_context(parent.shared_context());
        let read = child.open("/temp/test", Access::Read, false).unwrap();
        let mut bytes = [0; 5];
        assert_eq!(child.read(read, &mut bytes), Some(5));
        assert_eq!(&bytes, b"hello");
        let used = ram.snapshot().store_used;
        assert_eq!(parent.write(h, &vec![7; 8 * 4096]), None);
        assert_eq!(ram.snapshot().store_used, used);
        assert_eq!(parent.size(h), Some(5));
        ram.resize(12).unwrap();
        assert_eq!(parent.write(h, &vec![7; 8 * 4096]), Some(8 * 4096));
        assert_eq!(child.size(read), Some(8 * 4096));
        assert!(!parent.delete_file("/temp/test"));
        assert!(ram.resize(8).is_err()); // open descriptions keep data alive
        assert!(parent.close(h));
        assert!(parent.close(0xd2000000));
        assert!(child.close(read));
        assert!(parent.delete_file("/temp/test"));
        assert!(parent.ram_file_size("/temp/test").is_none());
        ram.resize(8).unwrap();
        assert!(parent.remove_ram_dir("/temp"));
        assert_eq!(ram.snapshot().store_used, 0);
    }

    #[test]
    fn memory_division_flash_and_card_are_not_ram_store() {
        let ram = crate::memory_division::MemoryDivision::default();
        let dir = tempfile::tempdir().unwrap();
        let mut vfs = Vfs::new();
        vfs.attach_ram(Some(ram.clone()));
        vfs.mount_save_dir("/Flash Disk", dir.path());
        vfs.mount_read_only("/SD Card", dir.path());
        let h = vfs.open("/Flash Disk/save", Access::Write, true).unwrap();
        assert_eq!(vfs.write(h, &vec![0; 4096]), Some(4096));
        assert_eq!(ram.snapshot().store_used, 0);
        assert!(vfs.open("/SD Card/missing", Access::Write, true).is_none());
        assert!(vfs.open("/../escape", Access::Write, true).is_none());
        assert!(vfs
            .open("/missing/parent/file", Access::Write, true)
            .is_none());
    }

    #[test]
    fn vfs_missing_file_does_not_borrow_from_another_existing_directory() {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "pockethle-vfs-missing-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir_all(root.join("First")).unwrap();
        std::fs::create_dir_all(root.join("Second")).unwrap();
        let movie = root.join("Second/asset.bin");
        std::fs::write(&movie, b"other game video").unwrap();
        let mut v = Vfs::new();
        v.mount_read_only("\\SD Card\\", &root);
        assert!(v
            .open("\\SD Card\\First\\ASSET.BIN", Access::Read, false)
            .is_none());
        assert!(v
            .open("\\SD Card\\First\\First\\ASSET.BIN", Access::Read, false)
            .is_none());
        assert!(v
            .open("\\SD Card\\First\\missing\\ASSET.BIN", Access::Read, false)
            .is_none());
        assert_eq!(
            v.resolve("\\SD Card\\Second\\ASSET.BIN"),
            Some(movie.clone())
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn read_only_basename_buckets_match_full_suffix_ranking() {
        let root = tempfile::tempdir().unwrap();
        for name in [
            "A/one.bmp",
            "B/one.bmp",
            "A/nested/Two.CMF",
            "hidden/private.dat",
            "exact.txt",
            "A/ü.bmp",
        ] {
            let path = root.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"asset").unwrap();
        }
        let mut v = Vfs::new();
        v.mount_read_only("\\SD Card\\", root.path());
        v.mount_isolated_save_dir("\\Private\\", root.path().join("hidden"));
        let mount = &v.mounts[0];
        let full = Vfs::collect_fallback_files(root.path());
        for wanted in [
            vec!["one.bmp"],
            vec!["a", "one.bmp"],
            vec!["b", "one.bmp"],
            vec!["nested", "two.cmf"],
            vec!["missing.wav"],
            vec![],
            vec!["hidden", "private.dat"],
            vec!["exact.txt"],
            vec!["ü.bmp"],
            vec!["Ü.bmp"],
        ] {
            assert_eq!(
                v.find_path_recursive(mount, &wanted),
                v.rank_fallback_files(mount, &wanted, &full),
                "{wanted:?}"
            );
        }
        let cached = mount.fallback_files.borrow();
        let index = cached.as_ref().unwrap();
        assert_eq!(index["one.bmp"].len(), 2);
        assert!(!index.contains_key("missing.wav"));
    }

    #[test]
    fn vfs_read_only_fallback_index_keeps_exact_lookup_priority_and_writable_mounts_live() {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "pockethle-vfs-index-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir_all(root.join("wrapper/Assets")).unwrap();
        let asset = root.join("wrapper/Assets/item.bin");
        std::fs::write(&asset, b"asset").unwrap();
        let mut v = Vfs::new();
        v.mount_read_only("\\Card\\", &root);
        for _ in 0..2 {
            assert_eq!(v.resolve("\\Card\\Assets\\ITEM.BIN"), Some(asset.clone()));
        }
        assert!(v.mounts[0].fallback_files.borrow().is_some());
        // Exact paths on newly mounted overlays still beat a warm index.
        let overlay = root.join("overlay");
        std::fs::create_dir_all(&overlay).unwrap();
        let exact = overlay.join("item.bin");
        std::fs::write(&exact, b"override").unwrap();
        v.mount_save_dir("\\Card\\Assets\\", &overlay);
        assert_eq!(v.resolve("\\Card\\Assets\\item.bin"), Some(exact));
        let mut writable = Vfs::new();
        writable.mount("\\Card\\", &root);
        assert!(!writable
            .resolve("\\Card\\unknown\\new.bin")
            .unwrap()
            .exists());
        let added = root.join("wrapper/Assets/new.bin");
        std::fs::write(&added, b"new").unwrap();
        assert_eq!(writable.resolve("\\Card\\unknown\\new.bin"), Some(added));
        assert!(writable.mounts[0].fallback_files.borrow().is_none());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn vfs_path_fallback_preserves_directories_and_rejects_ambiguous_names() {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "pockethle-vfs-suffix-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let correct = root.join("wrapper/Data/Fonts/font.cmf");
        let other = root.join("wrapper/Data/Frontend/Font/font.cmf");
        for (path, bytes) in [
            (&correct, b"game font".as_slice()),
            (&other, b"frontend font".as_slice()),
        ] {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }
        let mut v = Vfs::new();
        v.mount_read_only("\\SD Card\\", &root);
        let requested = "\\SD Card\\GZGA200035\\Data\\Fonts\\font.cmf";
        assert_eq!(v.resolve(requested), Some(correct.clone()));
        let handle = v.open(requested, Access::Read, false).unwrap();
        let mut bytes = [0; 9];
        assert_eq!(v.read(handle, &mut bytes), Some(9));
        assert_eq!(&bytes, b"game font");
        assert!(v
            .open("\\SD Card\\missing\\font.cmf", Access::Read, false)
            .is_none());
        // An exact path on a broader mount beats a basename fallback on
        // an overlay mounted more specifically.
        let exact = root.join("real/font.cmf");
        std::fs::create_dir_all(exact.parent().unwrap()).unwrap();
        std::fs::write(&exact, b"exact").unwrap();
        v.mount_read_only("\\SD Card\\real\\", root.join("wrapper/Data/Frontend/Font"));
        assert_eq!(v.resolve("\\SD Card\\real\\font.cmf"), Some(other));
        // A missing leaf on that specific overlay must not preempt the
        // existing, complete path on the broader card mount.
        let only = root.join("real/unique.bin");
        std::fs::write(&only, b"exact unique").unwrap();
        std::fs::write(
            root.join("wrapper/Data/Frontend/Font/unique.bin"),
            b"overlay exact",
        )
        .unwrap();
        let empty = root.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        let nested = empty.join("wrong/unique.bin");
        std::fs::create_dir_all(nested.parent().unwrap()).unwrap();
        std::fs::write(&nested, b"wrong basename").unwrap();
        let mut v2 = Vfs::new();
        v2.mount_read_only("\\SD Card\\", &root);
        v2.mount_read_only("\\SD Card\\real\\", &empty);
        assert_eq!(v2.resolve("\\SD Card\\real\\unique.bin"), Some(only));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn mas_buffer_swaps_follow_playback_and_report_sdk_states() {
        let mut v = Vfs::new();
        let h = v.open("MAS1:", Access::ReadWrite, false).unwrap();
        v.start_mp3_decoder(h, 123);
        let _ = v.feed_mp3_decoder(h, 32768);
        v.queue_mp3_buffer(h, 100);
        let _ = v.feed_mp3_decoder(h, 32768);
        v.queue_mp3_buffer(h, 200);
        assert_eq!(v.service_mp3_decoder(h, 50), None);
        assert_eq!(
            v.mp3_decoder_reply(h, 0x001d1018, 4),
            16384u32.to_le_bytes()
        );
        assert_eq!(v.service_mp3_decoder(h, 100), Some((123, 1)));
        assert_eq!(v.mp3_decoder_reply(h, 0x001d1010, 4), 4u32.to_le_bytes());
        v.pause_mp3_decoder(h, true);
        assert_eq!(v.service_mp3_decoder(h, 200), None);
        assert_eq!(v.mp3_decoder_reply(h, 0x001d1010, 4), 5u32.to_le_bytes());
        v.pause_mp3_decoder(h, false);
        assert_eq!(v.service_mp3_decoder(h, 200), Some((123, 1)));
        assert_eq!(v.service_mp3_decoder(h, 200), None);
        assert_eq!(v.mp3_decoder_reply(h, 0x001d1010, 4), 7u32.to_le_bytes());
        assert_eq!(
            v.mp3_decoder_reply(h, 0x001d1018, 4),
            65536u32.to_le_bytes()
        );
        v.stop_mp3_decoder(h);
        assert_eq!(v.mp3_decoder_reply(h, 0x001d1010, 4), 0u32.to_le_bytes());
        v.start_mp3_decoder(h, 456);
        assert_eq!(v.mp3_callback_event(h), 456);
        assert_eq!(v.mp3_decoder_reply(h, 0x001d1018, 4), 0u32.to_le_bytes());
    }

    #[test]
    fn mas_chunked_mp3_decode_matches_contiguous_decode() {
        // Generate complete silent MPEG-1 Layer III frames in memory.
        // Cross 32 KB and arbitrary split-frame boundaries without requiring
        // a binary fixture or an encoder on the developer's machine.
        let mut frame = vec![0u8; 417];
        frame[..4].copy_from_slice(&[0xff, 0xfb, 0x90, 0]);
        let data = frame.repeat(128);
        fn decode(data: &[u8], chunk: usize) -> Vec<i16> {
            let mut v = Vfs::new();
            let h = v.open("MAS1:", Access::ReadWrite, false).unwrap();
            let mut samples = Vec::new();
            for bytes in data.chunks(chunk) {
                let _ = v.feed_mp3_decoder_data(h, bytes);
                if let Some((rate, channels, pcm)) = v.take_mp3_decoder_pcm(h) {
                    assert_eq!((rate, channels), (44100, 2));
                    samples.extend(pcm);
                }
            }
            samples
        }
        let expected = decode(&data, data.len());
        assert!(expected.len() > 44100 * 2);
        assert_eq!(decode(&data, 32768), expected);
        assert_eq!(decode(&data, 701), expected);
    }

    #[test]
    fn diagnostic_concurrent_shared_cursor_preserves_every_record() {
        use std::sync::{Arc, Barrier};
        let dir = tempfile::tempdir().unwrap();
        let mut owner = Vfs::new();
        owner.mount("\\Data\\", dir.path());
        let h = owner
            .open("\\Data\\records", Access::ReadWrite, true)
            .unwrap();
        let barrier = Arc::new(Barrier::new(5));
        let mut workers = Vec::new();
        for tag in 0u8..4 {
            let object = owner.export_handle(h).unwrap();
            let barrier = barrier.clone();
            workers.push(std::thread::spawn(move || {
                let mut v = Vfs::new();
                assert!(v.import_handle(123, object));
                barrier.wait();
                for sequence in 0u8..128 {
                    let mut record = [tag; 64];
                    record[1] = sequence;
                    assert_eq!(v.write(123, &record), Some(64));
                    std::thread::yield_now();
                }
                assert!(v.close(123));
            }));
        }
        barrier.wait();
        assert!(owner.close(h)); // aliases must retain the open description
        for worker in workers {
            worker.join().unwrap();
        }
        let data = std::fs::read(dir.path().join("records")).unwrap();
        assert_eq!(data.len(), 4 * 128 * 64);
        let mut seen = [[false; 128]; 4];
        for record in data.chunks_exact(64) {
            let tag = record[0] as usize;
            let sequence = record[1] as usize;
            assert!(tag < 4 && sequence < 128);
            assert!(!seen[tag][sequence], "duplicate record");
            seen[tag][sequence] = true;
            assert!(record[2..].iter().all(|&b| b as usize == tag), "torn write");
        }
        assert!(seen.iter().flatten().all(|v| *v));
    }

    #[test]
    fn diagnostic_storage_flush_reports_poisoned_backend() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vfs::new();
        v.mount("\\Data\\", dir.path());
        let h = v.open("\\Data\\save", Access::Write, true).unwrap();
        assert_eq!(v.write(h, b"previous bytes"), Some(14));
        let file = v.handles.get(&h).unwrap().clone();
        assert!(std::thread::spawn(move || {
            let _guard = file.lock().unwrap();
            panic!("intentional backend failure injection");
        })
        .join()
        .is_err());
        assert!(v.flush(h).is_err());
        assert_eq!(
            std::fs::read(dir.path().join("save")).unwrap(),
            b"previous bytes"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn diagnostic_real_host_write_failure_is_not_success() {
        let mut v = Vfs::new();
        v.mount("\\Device\\", "/dev");
        let h = v.open("\\Device\\full", Access::Write, false).unwrap();
        assert_eq!(v.write(h, b"cannot fit"), None);
        assert!(v.close(h));
    }

    // Invoked in a separate test process by the parent below. Nothing runs in
    // the ordinary suite unless the private child environment is supplied.
    #[test]
    fn diagnostic_forced_exit_writer_child() {
        let Some(root) = std::env::var_os("POCKETHLE_VFS_KILL_CHILD") else {
            return;
        };
        let root = PathBuf::from(root);
        #[cfg(target_os = "linux")]
        if std::env::var_os("POCKETHLE_VFS_SHORT_WRITE").is_some() {
            let mut v = Vfs::new();
            v.mount_save_dir("\\Flash Disk\\", &root);
            let h = v
                .open_file("\\Flash Disk\\partial", 3, 3, 1, false, 0)
                .unwrap()
                .handle;
            let bytes = vec![0x5a; 16387];
            let n = v
                .write(h, &bytes)
                .expect("expected a genuine short host write");
            assert!(n > 0 && n < bytes.len(), "file-size limit was not applied");
            assert_eq!(v.size(h), Some(n as u64));
            assert_eq!(v.seek(h, 0, SeekKind::Current), Some(n as u64));
            assert_eq!(
                v.disk_space("\\Flash Disk\\").unwrap().1,
                32 * 1024 * 1024 - n as u64
            );
            assert_eq!(v.write(h, b"X"), None);
            assert_eq!(v.size(h), Some(n as u64));
            assert_eq!(
                v.disk_space("\\Flash Disk\\").unwrap().1,
                32 * 1024 * 1024 - n as u64
            );
            assert!(v.close(h));
            assert_eq!(std::fs::read(root.join("partial")).unwrap(), bytes[..n]);
            return;
        }
        let mut v = Vfs::new();
        v.mount("\\Data\\", &root);
        let h = v.open("\\Data\\save", Access::Write, true).unwrap();
        let bytes: Vec<u8> = (0..16387).map(|i| (i * 37 + 11) as u8).collect();
        assert_eq!(v.write(h, &bytes), Some(bytes.len()));
        v.flush(h).unwrap();
        // Still-open handle: killing this process must bypass Vfs::drop/close.
        std::fs::write(root.join("ready"), b"ready").unwrap();
        loop {
            std::thread::park();
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn diagnostic_host_partial_write_accounts_only_persisted_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let executable = std::env::current_exe()
            .unwrap_or_else(|_| PathBuf::from(std::env::args_os().next().unwrap()));
        // Apply RLIMIT_FSIZE only to a fresh child; never alter the test runner's
        // limits or signal handlers. The shell's $@ passes paths without interpolation.
        let output = std::process::Command::new("sh")
            .args([
                "-c",
                "trap '' 25; ulimit -f 4 || exit 90; exec \"$@\"",
                "pockethle-short-write",
            ])
            .arg(executable)
            .args([
                "--exact",
                "vfs::tests::diagnostic_forced_exit_writer_child",
                "--nocapture",
            ])
            .env("POCKETHLE_VFS_KILL_CHILD", dir.path())
            .env("POCKETHLE_VFS_SHORT_WRITE", "1")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[cfg(unix)]
    #[test]
    fn diagnostic_symlink_escape_cannot_read_or_mutate_external_files() {
        let dir = tempfile::tempdir().unwrap();
        let external = tempfile::tempdir().unwrap();
        std::fs::write(external.path().join("original"), b"untouched").unwrap();
        std::os::unix::fs::symlink(external.path(), dir.path().join("escape")).unwrap();
        let mut v = Vfs::new();
        v.mount_save_dir("\\Data\\", dir.path());
        assert!(v
            .open_file("\\Data\\escape\\original", 1, 3, 3, false, 0)
            .is_err());
        assert!(v
            .open_file("\\Data\\escape\\new", 2, 3, 2, false, 0)
            .is_err());
        assert!(v.delete("\\Data\\escape\\original").is_err());
        assert_eq!(
            std::fs::read(external.path().join("original")).unwrap(),
            b"untouched"
        );
        assert!(!external.path().join("new").exists());
    }

    #[test]
    fn diagnostic_forced_host_exit_preserves_flushed_prefix() {
        use std::time::{Duration, Instant};
        let dir = tempfile::tempdir().unwrap();
        let executable = std::env::current_exe()
            .or_else(|_| {
                std::env::args_os()
                    .next()
                    .map(PathBuf::from)
                    .filter(|p| p.is_file())
                    .ok_or_else(|| {
                        std::io::Error::new(
                            std::io::ErrorKind::NotFound,
                            "test executable unavailable",
                        )
                    })
            })
            .unwrap();
        let mut child = std::process::Command::new(executable)
            .args([
                "--exact",
                "vfs::tests::diagnostic_forced_exit_writer_child",
                "--nocapture",
            ])
            .env("POCKETHLE_VFS_KILL_CHILD", dir.path())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !dir.path().join("ready").exists() && Instant::now() < deadline {
            if child.try_wait().unwrap().is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let ready = dir.path().join("ready").exists();
        let _ = child.kill();
        child.wait().unwrap();
        assert!(ready, "child did not reach the open-handle checkpoint");
        let expected: Vec<u8> = (0..16387).map(|i| (i * 37 + 11) as u8).collect();
        assert_eq!(std::fs::read(dir.path().join("save")).unwrap(), expected);
    }

    #[test]
    fn stdio_read_ahead_batches_bytes_and_shares_the_logical_cursor() {
        let dir = tempfile::tempdir().unwrap();
        let data: Vec<u8> = (0..40_000).map(|i| (i % 251) as u8).collect();
        std::fs::write(dir.path().join("stream.bin"), &data).unwrap();
        let mut v = Vfs::new();
        v.mount("\\Data\\", dir.path());
        let h = v.open("\\Data\\stream.bin", Access::Read, false).unwrap();
        let alias = 0xd2000000;
        assert!(v.duplicate_file(h, alias));
        let mut byte = [0];
        for expected in &data[..1000] {
            assert_eq!(v.read_stdio(h, &mut byte), Some(1));
            assert_eq!(byte[0], *expected);
            assert!(v.has_stdio_read_ahead(alias));
        }
        // One host read covers these 1000 CRT requests, without one seek or
        // metadata query per byte to implement the buffer itself.
        assert_eq!(
            v.handles[&h]
                .lock()
                .unwrap()
                .file
                .stream_position()
                .unwrap(),
            16 * 1024
        );
        assert_eq!(v.position(alias), Some(1000));
        assert!(v.has_stdio_read_ahead(alias));
        assert!(v.close(h));
        let mut tail = vec![0; data.len() - 1000];
        assert_eq!(v.read_stdio(alias, &mut tail), Some(tail.len()));
        assert_eq!(tail, data[1000..]);
        assert!(!v.has_stdio_read_ahead(alias));
        assert_eq!(v.read_stdio(alias, &mut byte), Some(0));
        assert_eq!(v.seek(alias, -5, SeekKind::End), Some(39_995));
        assert_eq!(v.read_stdio(alias, &mut byte), Some(1));
        assert_eq!(byte[0], data[39_995]);
        assert_eq!(v.seek(alias, -1, SeekKind::Current), Some(39_995));
        assert_eq!(v.read_stdio(alias, &mut byte), Some(1));
        assert_eq!(byte[0], data[39_995]);
        assert_eq!(v.seek(alias, -50_000, SeekKind::Current), None);
        assert_eq!(v.seek(alias, 0, SeekKind::Current), Some(39_996));
    }

    #[test]
    fn stdio_read_ahead_synchronizes_raw_io_writes_flush_and_truncation() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("stream.bin"), b"abcdefgh").unwrap();
        let mut v = Vfs::new();
        v.mount("\\Data\\", dir.path());
        let h = v
            .open("\\Data\\stream.bin", Access::ReadWrite, false)
            .unwrap();
        let mut byte = [0];
        assert_eq!(v.read_stdio(h, &mut byte), Some(1));
        assert_eq!(&byte, b"a");
        assert!(v.has_stdio_read_ahead(h));
        assert_eq!(v.read(h, &mut byte), Some(1));
        assert_eq!(&byte, b"b");
        assert!(!v.has_stdio_read_ahead(h));
        assert_eq!(v.read_stdio(h, &mut byte), Some(1));
        assert_eq!(&byte, b"c");
        assert_eq!(v.write(h, b"XY"), Some(2));
        assert_eq!(v.seek(h, 0, SeekKind::Current), Some(5));
        assert_eq!(v.read_stdio(h, &mut byte), Some(1));
        assert_eq!(&byte, b"f");
        v.flush(h).unwrap();
        assert!(!v.has_stdio_read_ahead(h));
        assert_eq!(v.seek(h, 0, SeekKind::Current), Some(6));
        assert_eq!(v.read_stdio(h, &mut byte), Some(1));
        assert_eq!(&byte, b"g");
        assert!(v.set_end_of_file(h));
        assert_eq!(v.size(h), Some(7));
        assert_eq!(
            std::fs::read(dir.path().join("stream.bin")).unwrap(),
            b"abcXYfg"
        );
        assert_eq!(v.read_stdio(h, &mut byte), Some(0));
    }

    #[test]
    fn stdio_read_ahead_is_disabled_for_mapped_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("stream.bin"), b"abcdef").unwrap();
        let mut v = Vfs::new();
        v.mount("\\Data\\", dir.path());
        let h = v
            .open_file("\\Data\\stream.bin", 3, 3, 3, false, 0)
            .unwrap()
            .handle;
        let mut byte = [0];
        assert_eq!(v.read_stdio(h, &mut byte), Some(1));
        assert!(v.has_stdio_read_ahead(h));
        let mapping = v.mapping_backing(h, 6, true).unwrap();
        assert!(!v.has_stdio_read_ahead(h));
        unsafe {
            mapping.memory.write(1, b"Z").unwrap();
        }
        assert_eq!(v.read_stdio(h, &mut byte), Some(1));
        assert_eq!(&byte, b"Z");
        assert_eq!(v.seek(h, 0, SeekKind::Current), Some(2));
        assert!(!v.has_stdio_read_ahead(h));
    }

    #[test]
    fn stdio_explicit_seek_refreshes_input_after_another_handle_writes() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("stream.bin"), b"abcdef").unwrap();
        let mut v = Vfs::new();
        v.mount("\\Data\\", dir.path());
        let h = v.open("\\Data\\stream.bin", Access::Read, false).unwrap();
        let writer = v
            .open("\\Data\\stream.bin", Access::ReadWrite, false)
            .unwrap();
        let mut byte = [0];
        assert_eq!(v.read_stdio(h, &mut byte), Some(1));
        assert_eq!(&byte, b"a");
        assert_eq!(v.seek(writer, 1, SeekKind::Begin), Some(1));
        assert_eq!(v.write(writer, b"Z"), Some(1));
        assert_eq!(v.position(h), Some(1));
        assert!(v.has_stdio_read_ahead(h));
        assert_eq!(v.seek(h, 0, SeekKind::Current), Some(1));
        assert!(!v.has_stdio_read_ahead(h));
        assert_eq!(v.read_stdio(h, &mut byte), Some(1));
        assert_eq!(&byte, b"Z");
    }

    #[test]
    fn vfs_duplicate_file_shares_position_and_survives_independent_close() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("stream.bin"), b"abcdef").unwrap();
        let mut v = Vfs::new();
        v.mount("\\Data\\", dir.path());
        let original = v
            .open("\\Data\\stream.bin", Access::ReadWrite, false)
            .unwrap();
        let alias = 0xd2000000;
        assert!(v.duplicate_file(original, alias));
        let mut bytes = [0u8; 2];
        assert_eq!(v.read(original, &mut bytes), Some(2));
        assert_eq!(&bytes, b"ab");
        assert_eq!(v.read(alias, &mut bytes), Some(2));
        assert_eq!(&bytes, b"cd");
        v.mark_text_mode(original);
        assert!(v.is_text_mode(alias));
        assert!(v.close(original));
        assert!(!v.is_open(original));
        assert_eq!(v.read(alias, &mut bytes), Some(2));
        assert_eq!(&bytes, b"ef");
        assert_eq!(v.seek(alias, 0, SeekKind::Begin), Some(0));
        assert_eq!(v.write(alias, b"XY"), Some(2));
        assert!(v.close(alias));
        assert_eq!(
            std::fs::read(dir.path().join("stream.bin")).unwrap(),
            b"XYcdef"
        );
    }

    #[test]
    fn mounted_volume_without_initial_slash_resolves_directories_and_keeps_write_policy() {
        let card = tempfile::tempdir().unwrap();
        let app = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(card.path().join("DataCD")).unwrap();
        std::fs::write(card.path().join("DataCD/map.qd"), b"card").unwrap();
        std::fs::create_dir_all(app.path().join("SD Card/DataCD")).unwrap();
        std::fs::write(app.path().join("SD Card/DataCD/map.qd"), b"local").unwrap();
        let mut v = Vfs::new();
        v.mount_read_only("/SD Card/", card.path());
        v.mount("/Application/", app.path());
        v.set_default_dir("/Application/");
        assert_eq!(
            v.resolve("sD cArD/DataCD"),
            Some(card.path().join("DataCD"))
        );
        assert_eq!(v.attributes("SD Card/DataCD").unwrap() & 0x10, 0x10);
        assert_eq!(v.list_dir("SD Card/DataCD").unwrap()[0].0, "map.qd");
        assert_eq!(
            v.resolve(".\\SD Card/DataCD/map.qd"),
            Some(app.path().join("SD Card/DataCD/map.qd"))
        );
        assert!(v
            .open_file("SD Card/DataCD/map.qd", 2, 3, 2, false, 0)
            .is_err());
        assert!(v
            .open_file("SD Card/../../escape", 2, 3, 2, false, 0)
            .is_err());
        assert_eq!(
            std::fs::read(card.path().join("DataCD/map.qd")).unwrap(),
            b"card"
        );
        let writable = tempfile::tempdir().unwrap();
        v.mount_save_dir("/SD Card/Save/", writable.path());
        assert!(v
            .open_file("SD Card/Save/trip.dat", 2, 3, 2, false, 0)
            .is_ok());
        assert!(writable.path().join("trip.dat").is_file());
    }

    #[test]
    fn isolated_documents_do_not_leak_through_parent_overlay() {
        let installed = tempfile::tempdir().unwrap();
        let saves = tempfile::tempdir().unwrap();
        let documents = saves.path().join("my-documents");
        std::fs::create_dir_all(documents.join("nested")).unwrap();
        std::fs::write(documents.join("nested/private.sav"), b"old documents").unwrap();
        std::fs::write(saves.path().join("progress.sav"), b"old save").unwrap();
        // Installed assets with the same directory name must remain visible.
        std::fs::create_dir(installed.path().join("my-documents")).unwrap();
        std::fs::write(installed.path().join("my-documents/asset.dat"), b"asset").unwrap();
        let mut v = Vfs::new();
        v.mount_read_only("/Program Files/Example/", installed.path());
        v.mount_save_dir("/Program Files/Example/", saves.path());
        v.mount_isolated_save_dir("/My Documents/", &documents);
        assert_eq!(
            v.resolve("/My Documents/nested/private.sav"),
            Some(documents.join("nested/private.sav"))
        );
        assert!(v
            .open("/My Documents/nested/private.sav", Access::Read, false)
            .is_some());
        assert!(v
            .open_file(
                "/Program Files/Example/my-documents/nested/private.sav",
                1,
                3,
                3,
                false,
                0
            )
            .is_err());
        assert!(v
            .open_file(
                "/Program Files/Example/my-documents/new.sav",
                2,
                3,
                2,
                false,
                0
            )
            .is_err());
        assert!(v
            .open(
                "/Program Files/Example/my-documents/asset.dat",
                Access::Read,
                false
            )
            .is_some());
        let listing = v.list_dir("/Program Files/Example/my-documents").unwrap();
        assert_eq!(
            listing.iter().map(|e| e.0.as_str()).collect::<Vec<_>>(),
            ["asset.dat"]
        );
        let handle = v
            .open("/My Documents/new.sav", Access::Write, true)
            .unwrap();
        assert_eq!(v.write(handle, b"new documents"), Some(13));
        v.close(handle);
        assert_eq!(
            std::fs::read(documents.join("new.sav")).unwrap(),
            b"new documents"
        );
        assert_eq!(
            std::fs::read(documents.join("nested/private.sav")).unwrap(),
            b"old documents"
        );
        assert_eq!(
            std::fs::read(saves.path().join("progress.sav")).unwrap(),
            b"old save"
        );
    }

    #[test]
    fn isolated_empty_backing_is_not_a_game_subdirectory() {
        let saves = tempfile::tempdir().unwrap();
        let mut v = Vfs::new();
        v.mount_save_dir("/Game/", saves.path());
        v.mount_isolated_save_dir("/My Documents/", saves.path().join("my-documents"));
        std::fs::write(saves.path().join("data.dat"), b"data").unwrap();
        let listing = v.list_dir("/Game/").unwrap();
        assert_eq!(
            listing.iter().map(|e| e.0.as_str()).collect::<Vec<_>>(),
            ["data.dat"]
        );
        assert!(v.list_dir("/Game/my-documents").is_none());
        assert!(v.attributes("/Game/my-documents").is_err());
        assert!(v.open("/Game/private.sav", Access::Read, false).is_none());
        std::fs::write(saves.path().join("my-documents/private.sav"), b"private").unwrap();
        // Recursive basename fallback must not bypass the isolation either.
        assert!(v.open("/Game/private.sav", Access::Read, false).is_none());
        assert!(v
            .open("/My Documents/private.sav", Access::Read, false)
            .is_some());
    }

    #[test]
    fn mount_resolves_guest_paths() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("hello.txt"), b"hi").unwrap();
        let mut v = Vfs::new();
        v.mount("\\Application\\", dir.path());
        let p = v.resolve("\\Application\\hello.txt").unwrap();
        assert!(p.ends_with("hello.txt"));
        assert!(v.resolve("\\Other\\thing.txt").is_none());
    }

    #[test]
    fn rooted_parent_selects_the_destination_mount_and_its_permissions() {
        let docs = tempfile::tempdir().unwrap();
        let app = tempfile::tempdir().unwrap();
        std::fs::write(app.path().join("music.wav"), b"pcm").unwrap();
        let mut v = Vfs::new();
        v.mount(r"\Documents", docs.path());
        v.mount_read_only_filesystem(r"\Programs", app.path());
        let path = r"\Documents\..\Programs\music.wav";
        assert_eq!(v.read_file_bytes(path, 8).unwrap(), b"pcm");
        assert!(v.open_file(path, 2, 3, 2, false, 0).is_err());
        assert!(v.resolve(r"\Documents\..\..\Programs\music.wav").is_none());
        assert_eq!(std::fs::read(app.path().join("music.wav")).unwrap(), b"pcm");
    }

    #[test]
    fn refuses_parent_dir_escape() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vfs::new();
        v.mount("\\App\\", dir.path());
        assert!(v.resolve("\\App\\..\\..\\etc\\passwd").is_none());
    }

    #[test]
    fn dos_aliases_resolve_mount_ancestors_files_and_writable_overlays() {
        let installed = tempfile::tempdir().unwrap();
        let saved = tempfile::tempdir().unwrap();
        std::fs::write(installed.path().join("sprites.bar"), b"sprites").unwrap();
        std::fs::create_dir(installed.path().join("Sound Effects")).unwrap();
        let sound = installed.path().join("Sound Effects/Introduction.wav");
        std::fs::write(&sound, b"sound").unwrap();
        let mut v = Vfs::new();
        v.mount_read_only(r"\Program Files\Brothers in arms 3D\", installed.path());
        v.mount_save_dir(r"\Program Files\Brothers in arms 3D\", saved.path());
        assert_eq!(
            v.resolve(r"\Progra~1\Brothe~1\sprites.bar"),
            Some(installed.path().join("sprites.bar"))
        );
        assert_eq!(
            v.resolve(r"\PROGRA~1\BROTHE~1\SOUNDE~1\INTROD~1.WAV"),
            Some(sound)
        );
        let handle = v
            .open(r"\Progra~1\Brothe~1\data.sav", Access::Write, true)
            .unwrap();
        assert_eq!(v.write(handle, b"save"), Some(4));
        assert!(v.close(handle));
        assert_eq!(
            std::fs::read(saved.path().join("data.sav")).unwrap(),
            b"save"
        );
        assert_eq!(
            v.resolve(r"\Program Files\Brothers in arms 3D\data.sav"),
            Some(saved.path().join("data.sav"))
        );
        let handle = v
            .open_file(r"\Progra~1\Brothe~1\data.sav", 1, 0, 3, false, 0)
            .unwrap()
            .handle;
        assert_eq!(
            v.open_file(
                r"\Program Files\Brothers in arms 3D\data.sav",
                1,
                3,
                3,
                false,
                0
            ),
            Err(32)
        );
        assert!(v.close(handle));
        v.set_default_dir(r"\Program Files\Brothers in arms 3D\");
        assert!(v.resolve(r"SOUNDE~1\INTROD~1.WAV").unwrap().is_file());
        assert!(v.resolve(r"\Progra~1\Brothe~1\..\..\outside.bin").is_none());
    }

    #[test]
    fn dos_aliases_preserve_literal_names_and_refuse_ambiguous_guesses() {
        let installed = tempfile::tempdir().unwrap();
        std::fs::write(installed.path().join("Introduction one.wav"), b"one").unwrap();
        std::fs::write(installed.path().join("Introduction two.wav"), b"two").unwrap();
        let mut v = Vfs::new();
        v.mount_read_only(r"\Program Files\", installed.path());
        assert_eq!(
            v.resolve(r"\Progra~1\INTROD~1.WAV"),
            Some(installed.path().join("introd~1.wav"))
        );
        assert!(v
            .open(r"\Progra~1\INTROD~1.WAV", Access::Read, false)
            .is_none());
        let literal = installed.path().join("INTROD~1.WAV");
        std::fs::write(&literal, b"literal").unwrap();
        assert_eq!(v.resolve(r"\Progra~1\INTROD~1.WAV"), Some(literal));
        let other = tempfile::tempdir().unwrap();
        v.mount_read_only(r"\Program Files Other\", other.path());
        assert_eq!(
            v.normalise_guest_path(r"\Progra~1\INTROD~1.WAV"),
            "/progra~1/introd~1.wav"
        );
    }

    #[cfg(unix)]
    #[test]
    fn mounted_file_lookup_rejects_external_aliases_and_suffix_matches() {
        let root = tempfile::tempdir().unwrap();
        let external = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("nested")).unwrap();
        std::fs::write(root.path().join("nested/Library.dll"), b"library").unwrap();
        std::fs::write(external.path().join("External.dll"), b"outside").unwrap();
        std::os::unix::fs::symlink(external.path(), root.path().join("outside")).unwrap();
        let mut vfs = Vfs::new();
        vfs.mount_read_only(r"\", root.path());
        assert!(vfs.resolve_mounted_file(r"\outside\External.dll").is_none());
        assert!(vfs.resolve_mounted_file(r"\Library.dll").is_none());
        assert_eq!(
            vfs.resolve_mounted_file(r"\NESTED\library.dll"),
            Some(root.path().join("nested/Library.dll"))
        );
    }

    #[test]
    fn resolves_parent_segments_that_stay_inside_the_mount() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir
            .path()
            .join("resources")
            .join("scenes")
            .join("Level1")
            .join("flyable.properties");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, b"level=1").unwrap();
        let mut v = Vfs::new();
        v.mount(r"\Program Files\OmniGSoft\Chopper Fight 1.1\", dir.path());
        v.set_default_dir(r"\Program Files\OmniGSoft\Chopper Fight 1.1\bin");
        assert_eq!(
            v.resolve(r"..\resources\scenes\Level1\flyable.properties"),
            Some(file)
        );
    }

    #[test]
    fn read_only_mount_rejects_writes() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("data.bin"), b"abcdef").unwrap();
        let mut v = Vfs::new();
        v.mount_read_only("\\Rom\\", dir.path());
        assert!(v.open("\\Rom\\data.bin", Access::Read, false).is_some());
        assert!(v.open("\\Rom\\new.bin", Access::Write, true).is_none());
    }

    #[test]
    fn resolved_path_reports_stored_spelling_even_on_case_insensitive_hosts() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("Models")).unwrap();
        std::fs::write(dir.path().join("Models/Vehicle.DAT"), b"asset").unwrap();
        let mut v = Vfs::new();
        v.mount_read_only("\\Game\\", dir.path());
        let resolved = v.resolve("\\game\\models\\vehicle.dat").unwrap();
        // Path comparison itself is case-sensitive, even if the host filesystem
        // accepts all case variants. This used to fail on Windows only.
        assert_eq!(resolved.file_name().unwrap(), "Vehicle.DAT");
        assert_eq!(resolved.parent().unwrap().file_name().unwrap(), "Models");
    }

    #[test]
    #[cfg(unix)]
    fn stored_spelling_lookup_prefers_exact_case_over_a_folded_sibling() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("Vehicle.DAT"), b"upper").unwrap();
        std::fs::write(dir.path().join("vehicle.dat"), b"lower").unwrap();
        let mut v = Vfs::new();
        v.mount_read_only("\\Game\\", dir.path());
        // resolve uses a folded key today, so test the component resolver with
        // the original spelling as used by writable opens/copy-up.
        let mount = &v.mounts[0];
        let resolved = v.host_path_for_mount(mount, "/Game/Vehicle.DAT").unwrap();
        assert_eq!(std::fs::read(resolved).unwrap(), b"upper");
    }

    #[test]
    fn writable_open_creates_nested_parent_directories() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vfs::new();
        v.mount("\\Save\\", dir.path());
        let h = v
            .open(
                "\\Save\\My Documents\\My Saved Games\\settings.pdb",
                Access::Write,
                true,
            )
            .unwrap();
        let host_path = v
            .resolve("\\Save\\My Documents\\My Saved Games\\settings.pdb")
            .unwrap();
        assert!(host_path.ends_with("My Documents/My Saved Games/settings.pdb"));
        assert_eq!(v.write(h, b"settings"), Some(8));
        v.flush(h).unwrap();
        v.close(h);
        assert_eq!(std::fs::read(host_path).unwrap(), b"settings");
    }

    #[test]
    fn writable_mount_supports_atomic_save_operations() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vfs::new();
        v.mount("\\Save\\", dir.path());
        assert!(v.create_dir("\\Save\\nested"));
        let h = v
            .open("\\Save\\nested\\old.dat", Access::Write, true)
            .unwrap();
        assert_eq!(v.write(h, b"save"), Some(4));
        v.flush(h).unwrap();
        v.close(h);
        assert!(v.move_file("\\Save\\nested\\old.dat", "\\Save\\nested\\new.dat"));
        assert!(v.delete_file("\\Save\\nested\\new.dat"));
        assert!(!v.move_file("\\Save\\nested\\missing.dat", "\\Other\\escape.dat"));
    }

    #[test]
    fn open_read_close_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("data.bin"), b"abcdef").unwrap();
        let mut v = Vfs::new();
        v.mount("\\App\\", dir.path());
        let h = v.open("\\App\\data.bin", Access::Read, false).unwrap();
        let mut buf = [0u8; 6];
        assert_eq!(v.read(h, &mut buf), Some(6));
        assert_eq!(&buf, b"abcdef");
        assert!(v.close(h));
        assert!(!v.is_open(h));
    }

    #[test]
    fn device_paths_do_not_fall_back_to_basename_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("ACS1:"), b"not a device").unwrap();
        let mut v = Vfs::new();
        v.mount("\\Application\\", dir.path());

        assert!(v.resolve("\\Application\\missing\\ACS1:").is_none());
    }

    /// `\SD Card\Vol:` is a handle on the volume, not a file. It must
    /// open even though no such host file exists, and it must not land
    /// in the file table — a volume handle only ever reaches
    /// `DeviceIoControl` and `CloseHandle`.
    #[test]
    fn volume_pseudo_file_opens_without_a_backing_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vfs::new();
        v.mount("\\SD Card\\", dir.path());

        let h = v.open("\\SD Card\\Vol:", Access::Read, false).unwrap();
        assert!(v.volume(h).is_some(), "handle should name a volume");
        assert!(!v.is_open(h), "a volume is not an open file");
        assert_eq!(v.volume(h).unwrap().prefix, "/sd card/");
        // Case is irrelevant on Windows CE, and the file does not exist
        // on the host either way.
        assert!(v.open("\\sd card\\vol:", Access::Read, false).is_some());
        assert!(v.close(h));
        assert!(v.volume(h).is_none());
    }

    #[test]
    fn flattened_toy_golf_marker_reports_the_original_card_serial() {
        let dir = tempfile::tempdir().unwrap();
        // Real Toy Golf marker supplied with the flattened installed game.
        std::fs::write(dir.path().join("GZGA200046"), [0x17, 0x0d, 0x8b, 0x6a]).unwrap();
        let mut v = Vfs::new();
        v.mount_read_only("\\SD Card\\", dir.path());
        v.mount_read_only("\\SD Card\\GZGA200046\\", dir.path());
        let h = v.open("\\SD Card\\Vol:", Access::Read, false).unwrap();
        let expected = 200046u32.wrapping_sub(0x6a8b0d17).wrapping_sub(1);
        assert_eq!(v.volume(h).unwrap().serial(), expected);
        let marker = v.resolve("\\SD Card\\GZGA200046\\GZGA200046").unwrap();
        assert_eq!(std::fs::read(marker).unwrap(), [0x17, 0x0d, 0x8b, 0x6a]);
    }

    #[test]
    fn copilot_gzap_marker_reports_original_card_serial() {
        let dir = tempfile::tempdir().unwrap();
        let app_name = "GZAP200001";
        let app = dir.path().join(app_name);
        std::fs::create_dir(&app).unwrap();
        // Original CoPilot UK marker, shipped in the game's SD-card image.
        std::fs::write(app.join(app_name), b"SHiZ").unwrap();
        let mut v = Vfs::new();
        v.mount_read_only("\\SD Card\\", dir.path());
        let h = v.open("\\SD Card\\Vol:", Access::Read, false).unwrap();
        assert_eq!(v.volume(h).unwrap().serial(), 0xa599_c4ed);

        // Also support the flattened layout produced by some game imports.
        let flat = tempfile::tempdir().unwrap();
        std::fs::write(flat.path().join(app_name), b"SHiZ").unwrap();
        let mut v = Vfs::new();
        v.mount_read_only("\\SD Card\\", flat.path());
        let h = v.open("\\SD Card\\Vol:", Access::Read, false).unwrap();
        assert_eq!(v.volume(h).unwrap().serial(), 0xa599_c4ed);
    }

    #[test]
    fn volume_serial_decodes_gizmondo_markers_across_multiple_titles() {
        let dir = tempfile::tempdir().unwrap();
        let serial = 0xb5f1_0053u32;
        // The identifiers are synthetic; the encoding is the SDK format.
        for id in [100_001u32, 100_002] {
            let name = format!("GZGA{id:06}");
            let game = dir.path().join(&name);
            std::fs::create_dir(&game).unwrap();
            let encoded = id.wrapping_sub(serial).wrapping_sub(1);
            std::fs::write(game.join(&name), encoded.to_le_bytes()).unwrap();
            let card = tempfile::tempdir().unwrap();
            let copy = card.path().join(&name);
            std::fs::create_dir(&copy).unwrap();
            std::fs::write(copy.join(&name), encoded.to_le_bytes()).unwrap();
            let mut single = Vfs::new();
            single.mount_read_only("\\SD Card\\", card.path());
            let handle = single.open("\\SD Card\\Vol:", Access::Read, false).unwrap();
            assert_eq!(single.volume(handle).unwrap().serial(), serial);
        }
        // An unrelated four-byte same-named file is not volume metadata.
        let unrelated = dir.path().join("Assets");
        std::fs::create_dir(&unrelated).unwrap();
        std::fs::write(unrelated.join("Assets"), 42u32.to_le_bytes()).unwrap();
        let malformed = dir.path().join("GZGAABCDEF");
        std::fs::create_dir(&malformed).unwrap();
        std::fs::write(malformed.join("GZGAABCDEF"), 42u32.to_le_bytes()).unwrap();
        let mut v = Vfs::new();
        v.mount_read_only("\\SD Card\\", dir.path());
        let h = v.open("\\SD Card\\Vol:", Access::Read, false).unwrap();
        assert_eq!(v.volume(h).unwrap().serial(), serial);
    }

    /// A volume with no marker still needs a serial: zero reads as "no
    /// card in the slot". It also has to be the same value next run, or
    /// a guest that remembers which card it saw sees a new one.
    #[test]
    fn volume_without_a_marker_has_a_stable_nonzero_serial() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("loose.txt"), b"x").unwrap();
        let mut v = Vfs::new();
        v.mount("\\Storage Card\\", dir.path());
        let h = v.open("\\Storage Card\\Vol:", Access::Read, false).unwrap();
        let first = v.volume(h).unwrap().serial();
        assert_ne!(first, 0);

        let mut again = Vfs::new();
        again.mount("\\Storage Card\\", dir.path());
        let h2 = again
            .open("\\Storage Card\\Vol:", Access::Read, false)
            .unwrap();
        assert_eq!(again.volume(h2).unwrap().serial(), first);
    }

    /// The `MAS1:` MP3 decoder is a stream device, not a file. It has to
    /// open with no mount behind it and accept written frames, because a
    /// title that fails to open it leaves its music player zeroed and
    /// then uses it anyway.
    #[test]
    fn mp3_decoder_device_opens_and_swallows_frames() {
        let mut v = Vfs::new();
        let h = v.open("MAS1:", Access::Write, false).unwrap();
        assert!(v.is_mp3_decoder(h));
        assert!(!v.is_open(h), "the decoder is not a file");
        assert!(v.volume(h).is_none());
        assert_eq!(v.feed_mp3_decoder(h, 417), Some(417));
        assert_eq!(v.feed_mp3_decoder(h, 417), Some(834));
        // Case-insensitive, like every other path here.
        assert!(v.open("mas1:", Access::Write, false).is_some());
        assert!(v.close(h));
        assert!(!v.is_mp3_decoder(h));
        assert_eq!(v.feed_mp3_decoder(h, 417), None);
    }

    /// Windows CE has no drive letters: a storage card is a directory in
    /// the object-store root. Enumerating `\` therefore has to report
    /// the mount point, with the capitalisation the mount was made with,
    /// or the card does not exist as far as the guest is concerned.
    #[test]
    fn root_enumeration_reports_nested_mount_points() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vfs::new();
        v.mount("\\SD Card\\", dir.path());
        let entries = v.list_dir("\\").expect("the root is always a directory");
        assert!(
            entries
                .iter()
                .any(|(name, _, is_dir)| name == "SD Card" && *is_dir),
            "root should list the card: {entries:?}"
        );
    }
}

#[cfg(test)]
mod storage_card_tests {
    use super::*;
    #[test]
    fn removable_card_attributes_apply_only_to_volume_root() {
        let card = tempfile::tempdir().unwrap();
        std::fs::create_dir(card.path().join("Maps")).unwrap();
        std::fs::write(card.path().join("Maps/test.dat"), b"map").unwrap();
        let mut v = Vfs::default();
        v.mount_read_only("\\SD Card\\", card.path());
        v.mount_read_only("\\Application\\", card.path());
        assert_eq!(v.attributes("\\SD Card").unwrap() & 0x111, 0x111);
        assert_eq!(v.attributes("\\sd card\\Maps").unwrap() & 0x110, 0x10);
        assert_eq!(
            v.attributes("\\SD Card\\Maps\\test.dat").unwrap() & 0x110,
            0
        );
        assert_eq!(v.attributes("\\Application").unwrap() & 0x100, 0);
        v.mount_read_only("\\Custom MMC\\", card.path());
        v.set_storage_card("\\Custom MMC\\", true);
        assert_eq!(v.attributes("\\Custom MMC").unwrap() & 0x110, 0x110);
        v.set_storage_card("\\Custom MMC\\", false);
        assert_eq!(v.attributes("\\Custom MMC").unwrap() & 0x100, 0);
    }
    #[test]
    fn cards_are_mounted_volumes_not_game_folders_and_aliases_are_unique() {
        let old = tempfile::tempdir().unwrap();
        let card = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let mut v = Vfs::default();
        v.mount_read_only("\\SD Card\\", old.path());
        v.mount_read_only("\\SD Card\\", card.path());
        v.mount_read_only("\\Storage Card\\", card.path());
        v.mount_read_only("\\Application\\", old.path());
        v.mount_read_only("\\SD Card\\France 7.20\\", second.path());
        assert_eq!(v.storage_cards(), vec!["SD Card"]);
        v.mount_read_only("\\My MMC\\", second.path());
        v.set_storage_card("\\My MMC\\", true);
        assert_eq!(v.storage_cards(), vec!["My MMC", "SD Card"]);
        v.set_storage_card("\\My MMC\\", false);
        assert_eq!(v.storage_cards(), vec!["SD Card"]);
    }
}
