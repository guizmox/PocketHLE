//! Each installation owns its records, partnership and sync history.
use super::{Client, Device};
use anyhow::{ensure, Context, Result};
use pocket_kernel::registry::RegistryValue::{Dword, Sz};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    hash::BuildHasher,
    path::Path,
};

mod contacts;
mod formats;
mod native;
use formats::{key, parse};
const LIMIT: usize = 8 * 1024 * 1024;
const MAX_RECORDS: usize = 10_000;
const MAX: u64 = 64 * 1024 * 1024;
const PARTNERS: &str = r"HKLM\Software\Microsoft\Windows CE Services\Partners";
type Records = BTreeMap<String, String>;

#[derive(Default, Serialize, Deserialize)]
struct Library {
    records: Records,
    machine: Machine,
    native: native::History,
    last_sync_ms: Option<u64>,
}
#[derive(Default, Serialize, Deserialize)]
struct Machine {
    id: u32,
    baseline: BTreeMap<String, Fingerprint>,
    contacts: BTreeMap<u32, String>,
}

const DATABASE: &str = "library-v3.bin";

fn open_library(root: &Path, profile: &str) -> Result<(std::path::PathBuf, File, Library)> {
    fs::create_dir_all(root)?;
    ensure!(
        root.parent()
            .is_some_and(|parent| pocket_cab::plain_path_below(parent, root, true)),
        "Invalid ActSync root"
    );
    // Profile strings need not be safe filenames, even on case-insensitive hosts.
    let dir = root.join(formats::hex_digest(profile.as_bytes()));
    fs::create_dir_all(&dir)?;
    ensure!(
        pocket_cab::plain_path_below(root, &dir, true),
        "Invalid ActSync directory"
    );
    for name in ["sync.lock", DATABASE] {
        let path = dir.join(name);
        match path.symlink_metadata() {
            Ok(_) => ensure!(
                pocket_cab::plain_path_below(&dir, &path, false),
                "Invalid ActSync file"
            ),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("sync.lock"))?;
    lock.try_lock().context("ActSync library busy")?;
    let db = match File::open(dir.join(DATABASE)) {
        Ok(f) => {
            let n = f.metadata()?.len();
            ensure!(n <= MAX, "Library too large");
            pocket_snapshot::read_value(f, n)?
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Library::default(),
        Err(e) => return Err(e.into()),
    };
    Ok((dir, lock, db))
}

fn persist(dir: &Path, db: &Library) -> Result<()> {
    ensure!(
        db.records.len() <= MAX_RECORDS && pocket_snapshot::value_len(db)? <= MAX,
        "ActSync library full"
    );
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    pocket_snapshot::write_value(&mut tmp, db)?;
    tmp.as_file().sync_all()?;
    tmp.persist(dir.join(DATABASE))?;
    Ok(())
}

pub(super) enum Action<'a> {
    Inspect,
    Import(&'a Path),
    Export(&'a Path),
    Sync,
    SyncDeletions,
    Remove(&'a Path),
}

impl Device {
    fn bind(&self, id: u32, slots: [u32; 2]) -> Result<()> {
        let mut registry = self.registry.process_view();
        let base = registry.isolated_copy();
        let mut staged = base.isolated_copy();
        // repllog advertises partner IDs only when a replication object exists.
        for object in ["Contacts", "Calendar", "Tasks", "Inbox"] {
            ensure!(
                staged.create_key(&format!(
                    r"HKLM\Windows CE Services\Synchronization\Objects\{object}"
                )),
                "Cannot register {object}"
            );
        }
        // calstore resolves its object store names through Explorer, including
        // on images shipped without the desktop PIM applications.
        let path = r"HKLM\Explorer\Database";
        for (key, name) in [
            ("AppointmentsDatabase", native::EVENTS),
            ("TasksDatabase", native::TASKS),
        ] {
            match base.value(path, key) {
                None => ensure!(
                    staged.create_key(path) && staged.set_value(path, key, Sz(name.into())),
                    "Cannot register {key}"
                ),
                Some(Sz(existing)) if existing.eq_ignore_ascii_case(name) => {}
                _ => anyhow::bail!("Nonstandard calendar mapping for {key}"),
            }
        }
        let path = r"HKLM\PMail\Attachments";
        if !base.contains_key(path) {
            ensure!(staged.create_key(path), "Cannot configure PMail");
            for (key, value) in [
                ("TopDir", "Windows"),
                ("MiddleDir", ""),
                ("BottomDir", "Attachments"),
            ] {
                ensure!(
                    staged.set_value(path, key, Sz(value.into())),
                    "Cannot configure attachment path"
                );
            }
        }
        let mut free = None;
        let mut existing = None;
        for i in [1, 2] {
            let path = format!(r"{PARTNERS}\P{i}");
            match (base.value(&path, "PId"), base.value(&path, "PName")) {
                (Some(Dword(n)), Some(Sz(name))) if n == id && name == "PocketHLE" => {
                    existing = Some(i)
                }
                (None | Some(Dword(0)), None) if free.is_none() => free = Some(i),
                _ => {}
            }
        }
        let i = existing
            .or(free)
            .context("Both guest partnership slots are occupied")?;
        if existing.is_some() {
            ensure!(
                slots.contains(&id),
                "Replication agent did not recognize the saved partnership"
            );
        }
        let path = format!(r"{PARTNERS}\P{i}");
        ensure!(
            staged.set_value(&path, "PId", Dword(id))
                && staged.set_value(&path, "PName", Sz("PocketHLE".into()))
                && staged.set_value(PARTNERS, "PCur", Dword(i))
                && registry.commit_isolated_persistent(&base, &staged),
            "Cannot save guest partnership"
        );
        Ok(())
    }

    fn sync_vfs(&self) -> pocket_kernel::vfs::Vfs {
        let mut vfs = pocket_kernel::vfs::Vfs::default();
        vfs.inherit_namespace(&self.mounts);
        vfs.attach_shared_context(self.shared.clone());
        vfs
    }

    pub(super) fn contact_revision(&self) -> Option<(std::time::SystemTime, u64)> {
        let meta = self.contacts.as_ref()?.metadata().ok()?;
        Some((meta.modified().ok()?, meta.len()))
    }

    pub(super) fn contact_count(&self) -> Result<Option<usize>> {
        self.contacts.as_deref().map(contacts::count).transpose()
    }

    pub(super) fn exchange(
        &self,
        action: Action,
        client: Option<&mut Client>,
        counts: &mut super::dock::Counts,
    ) -> Result<String> {
        let (root, profile) = self.library.as_ref().context("Missing library")?;
        let (dir, _lock, mut db) = open_library(root, profile)?;
        let dir = dir.as_path();
        counts.last_sync_ms = db.last_sync_ms;
        counts.local = Some(native::counts(&db.records));
        let mut prefix = String::new();
        let deletions = matches!(action, Action::SyncDeletions);
        match action {
            Action::Inspect => {
                counts.remote = [None; 4];
                counts.remote[0] = self.contact_count()?;
                let other = native::inspect(&mut self.sync_vfs())?;
                counts.remote[1..].copy_from_slice(&other.map(Some));
                return Ok(String::new());
            }
            Action::Export(path) if formats::extension(path) == "zip" => {
                return formats::archive(path, &db);
            }
            Action::Export(path) => return formats::export(path, &db.records),
            Action::Import(path) | Action::Remove(path) => {
                let data = super::dock::read_local(path, LIMIT)?;
                let incoming = parse(
                    path,
                    std::str::from_utf8(&data).context("Expected UTF-8 data")?,
                )?;
                drop(data);
                if matches!(action, Action::Remove(_)) {
                    ensure!(
                        incoming
                            .iter()
                            .all(|(id, raw)| db.records.get(id) == Some(raw)),
                        "Delete cancelled. Export the current records first"
                    );
                    for id in incoming.keys() {
                        db.records.remove(id);
                    }
                    persist(dir, &db)?;
                    counts.local = Some(native::counts(&db.records));
                    return Ok(format!(
                        "Removed {} locally. Confirm Sync deletions on this device.",
                        incoming.len()
                    ));
                }
                prefix = format!("Imported {} locally. ", incoming.len());
                db.records.extend(incoming);
                persist(dir, &db)?;
                counts.local = Some(native::counts(&db.records));
                if client.is_none() || self.restored {
                    return Ok(prefix);
                }
            }
            Action::Sync | Action::SyncDeletions => {}
        }
        let client = client
            .filter(|c| c.connected())
            .context("Enable ActSync first")?;
        let mut vfs = self.sync_vfs();
        let slots = client
            .slots
            .context("File channel only. Install the ROM sync components for synchronization")?;
        let paired = db.machine.id != 0
            && (1..=2).any(|i| {
                self.registry.value(&format!(r"{PARTNERS}\P{i}"), "PId")
                    == Some(Dword(db.machine.id))
            });
        if !paired {
            db.native = Default::default();
            let id = loop {
                let n = std::collections::hash_map::RandomState::new().hash_one(profile) as u32;
                if n != 0 && !slots.contains(&n) {
                    break n;
                }
            };
            db.machine = Machine {
                id,
                ..Default::default()
            };
            persist(dir, &db)?;
        }
        let machine = &mut db.machine;
        if client.bound != Some(machine.id) {
            self.bind(machine.id, slots)?;
            client.bound = Some(machine.id);
        }

        let sync = client.ui.begin();
        counts.remote = [None; 4];
        let mut conflicts = 0;
        if let Some(path) = &self.contacts {
            let (n, size) = contacts::sync(path, machine, &mut db.records, deletions)?;
            conflicts += n;
            counts.remote[0] = Some(size);
        }
        let report = native::sync(
            &mut vfs,
            machine.id,
            &mut db.native,
            &mut db.records,
            deletions,
        )?;
        counts.remote[1..].copy_from_slice(&report.counts.map(Some));
        conflicts += report.conflicts;
        let success = conflicts == 0 && report.skipped == 0;
        if success {
            db.last_sync_ms = Some(std::time::UNIX_EPOCH.elapsed()?.as_millis() as u64);
        }
        persist(dir, &db)?;
        counts.local = Some(native::counts(&db.records));
        counts.last_sync_ms = db.last_sync_ms;
        sync.complete(success);
        let skipped = if report.skipped == 0 {
            String::new()
        } else {
            format!(" · {} unsupported", report.skipped)
        };
        Ok(format!(
            "{prefix}Connected · {} records · {conflicts} conflicts{skipped}",
            db.records.len()
        ))
    }
}

#[derive(PartialEq, Debug)]
enum Change {
    Push,
    Pull,
    Equal,
    Conflict,
}
type Fingerprint = [u8; 32];

/// CE may discard UIDs. Never guess which of several identical projections
/// to pair, or push the ambiguous candidates back as new device records.
#[derive(Default)]
struct Candidates(BTreeMap<Fingerprint, Vec<String>>);

enum Pairing {
    New,
    Unique(String),
    Conflict,
}

impl Candidates {
    fn add(&mut self, revision: Fingerprint, id: &str) {
        self.0.entry(revision).or_default().push(id.to_owned());
    }

    fn resolve(&mut self, revision: &Fingerprint, blocked: &mut BTreeSet<String>) -> Pairing {
        let Some(ids) = self.0.get_mut(revision) else {
            return Pairing::New;
        };
        // An empty bucket has already been claimed by another guest row.
        if ids.len() == 1 {
            return Pairing::Unique(ids.remove(0));
        }
        blocked.extend(std::mem::take(ids));
        Pairing::Conflict
    }
}

fn fingerprint(data: &str) -> Fingerprint {
    use sha2::{Digest, Sha256};
    Sha256::digest(data.as_bytes()).into()
}

fn change(base: Option<&Fingerprint>, host: Fingerprint, guest: Fingerprint) -> Change {
    if host == guest {
        Change::Equal
    } else if base == Some(&host) {
        Change::Pull
    } else if base == Some(&guest) {
        Change::Push
    } else {
        Change::Conflict
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn profiles_have_independent_records_locks_and_timestamps() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let (a, lock, mut db) = open_library(root, "CE")?;
        db.records = parse(
            Path::new("one.vcf"),
            "BEGIN:VCARD\nUID:1\nFN:Alice\nEND:VCARD\n",
        )?;
        db.last_sync_ms = Some(1234);
        persist(&a, &db)?;
        let (b, _other_lock, other) = open_library(root, "ce")?;
        assert_ne!(a, b);
        assert!(open_library(root, "CE").is_err());
        assert!(other.records.is_empty());
        assert_eq!(other.last_sync_ms, None);
        drop(lock);
        let (_, _lock, reopened) = open_library(root, "CE")?;
        assert_eq!(reopened.records, db.records);
        assert_eq!(reopened.last_sync_ms, Some(1234));
        Ok(())
    }

    #[test]
    fn archive_contains_only_the_locked_library_and_never_replaces_files() -> Result<()> {
        use std::io::Read;
        let tmp = tempfile::tempdir()?;
        let (dir, _lock, mut db) = open_library(tmp.path(), "a")?;
        let (other, _other_lock, other_db) = open_library(tmp.path(), "b")?;
        persist(&other, &other_db)?;
        db.last_sync_ms = Some(42);
        db.machine.id = 7;
        let card = "BEGIN:VCARD\r\nUID:../outside\r\nFN:Pat\r\nEND:VCARD\r\n";
        db.records.insert(key(card)?, card.into());
        persist(&dir, &db)?;
        let path = tmp.path().join("library.zip");
        formats::archive(&path, &db)?;
        db.records.clear();
        assert!(formats::archive(&path, &db).is_err());
        let mut zip = zip::ZipArchive::new(File::open(path)?)?;
        assert_eq!(zip.len(), 2);
        let mut bytes = Vec::new();
        zip.by_name(DATABASE)?.read_to_end(&mut bytes)?;
        assert_eq!(bytes, fs::read(dir.join(DATABASE))?);
        let mut text = String::new();
        zip.by_name("Contacts/00000.vcf")?
            .read_to_string(&mut text)?;
        assert_eq!(text, card);
        Ok(())
    }

    #[test]
    fn host_reads_reject_directories_and_oversized_inputs() -> Result<()> {
        use super::super::dock::read_local;
        let tmp = tempfile::tempdir()?;
        assert!(read_local(tmp.path(), LIMIT).is_err());
        let file = tmp.path().join("input.vcf");
        File::create(&file)?.set_len(LIMIT as u64 + 1)?;
        assert!(read_local(&file, LIMIT).is_err());
        fs::write(&file, b"card")?;
        assert_eq!(read_local(&file, 4)?, b"card");
        Ok(())
    }

    #[test]
    fn invalid_database_does_not_replace_records_or_retain_lock() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let (dir, lock, _) = open_library(root, "image")?;
        drop(lock);
        let path = dir.join(DATABASE);
        fs::write(&path, b"broken")?;
        assert!(open_library(root, "image").is_err());
        assert_eq!(fs::read(&path)?, b"broken");
        File::create(&path)?.set_len(MAX + 1)?;
        assert!(open_library(root, "image").is_err());
        fs::remove_file(path)?;
        open_library(root, "image")?;
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn library_rejects_links_to_another_profile() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let (a, _lock, db) = open_library(root, "a")?;
        persist(&a, &db)?;
        let (b, lock, _) = open_library(root, "b")?;
        drop(lock);
        std::os::unix::fs::symlink(a.join(DATABASE), b.join(DATABASE))?;
        assert!(open_library(root, "b").is_err());
        Ok(())
    }

    #[test]
    fn merge_requires_a_common_revision() {
        let a = fingerprint("a");
        let b = fingerprint("b");
        assert_eq!(change(None, a, a), Change::Equal);
        assert_eq!(change(None, a, b), Change::Conflict);
        assert_eq!(change(Some(&a), a, b), Change::Pull);
        assert_eq!(change(Some(&b), a, b), Change::Push);
        assert_eq!(change(Some(&fingerprint("older")), a, b), Change::Conflict);
    }

    #[test]
    fn calendar_round_trip_preserves_task_and_event_with_same_uid() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("calendar.ics");
        let records=parse(&path,"BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:1\nSUMMARY:Lunch\nEND:VEVENT\nBEGIN:VTODO\nUID:1\nSUMMARY:Call\nEND:VTODO\nEND:VCALENDAR\n")?;
        assert_eq!(records.len(), 2);
        formats::export(&path, &records)?;
        assert!(formats::export(&path, &records).is_err());
        assert_eq!(parse(&path, &fs::read_to_string(&path)?)?, records);
        Ok(())
    }
    #[test]
    fn ambiguous_contact_does_not_bind_or_push_duplicates() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("contacts.json");
        let card = "BEGIN:VCARD\nUID:1\nFN:Pat\nTEL:123\nEND:VCARD\n";
        let mut records = parse(Path::new("x.vcf"), card)?;
        contacts::sync(&path, &mut Machine::default(), &mut records, false)?;
        records.extend(parse(Path::new("x.vcf"), &card.replace("UID:1", "UID:2"))?);
        let mut machine = Machine::default();
        for _ in 0..2 {
            assert_eq!(
                contacts::sync(&path, &mut machine, &mut records, true)?,
                (1, 1)
            );
            assert!(machine.contacts.is_empty());
            assert_eq!(records.len(), 2);
        }
        Ok(())
    }

    #[test]
    fn contact_readback_compares_decoded_fields() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("contacts.json");
        let mut machine = Machine::default();
        for name in ["Doe, Jo", r"Doe\, Jo", r"Jo\nDoe", r"Jo\\Doe"] {
            let card = format!("BEGIN:VCARD\nUID:1\nFN:{name}\nTEL:123\nEND:VCARD\n");
            let mut records = parse(Path::new("x.vcf"), &card)?;
            for _ in 0..2 {
                assert_eq!(
                    contacts::sync(&path, &mut machine, &mut records, false)?,
                    (0, 1)
                );
                assert_eq!(
                    formats::field(records.values().next().unwrap(), "FN"),
                    Some(name)
                );
            }
        }
        Ok(())
    }

    #[test]
    fn contacts_keep_extra_properties_and_do_not_duplicate() -> Result<()> {
        use pocket_kernel::cedb::{ContactStore, GIVEN_NAME};
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("contacts.json");
        let mut machine = Machine::default();
        let mut records = parse(
            Path::new("x.vcf"),
            "BEGIN:VCARD\nUID:1\nFN:John\nTEL:123\nEMAIL:user@example.org\nEND:VCARD\n",
        )?;
        let mut store = ContactStore::default();
        store.path = Some(path.clone());
        for _ in 0..2 {
            assert_eq!(
                contacts::sync(&path, &mut machine, &mut records, false)?.0,
                0
            );
        }
        store.update(|db| {
            assert_eq!(db.records.len(), 1);
            db.records
                .values_mut()
                .next()?
                .insert(GIVEN_NAME, "Thomas".encode_utf16().collect());
            Some(())
        })?;
        contacts::sync(&path, &mut machine, &mut records, false)?;
        let card = records.values().next().unwrap();
        assert_eq!(formats::field(card, "FN"), Some("Thomas"));
        assert_eq!(formats::field(card, "EMAIL"), Some("user@example.org"));
        Ok(())
    }
}
