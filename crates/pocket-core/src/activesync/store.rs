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
const COMMITTED: &str = "library.committed";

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
    for name in ["sync.lock", DATABASE, COMMITTED] {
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
    let lock = match pocket_host_fs::lock::acquire(
        &dir.join("sync.lock"),
        pocket_host_fs::lock::Mode::NonBlocking,
    ) {
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
            anyhow::bail!("ActSync library busy")
        }
        result => result.context("Cannot lock ActSync library")?,
    };
    // Only completed guest writes can leave a committed revision. Validate
    // it under the profile lock before replacing the previous database.
    let pending = dir.join(COMMITTED);
    let recover = pending.try_exists()?;
    let db = match File::open(if recover {
        pending.clone()
    } else {
        dir.join(DATABASE)
    }) {
        Ok(f) => {
            let n = f.metadata()?.len();
            ensure!(n <= MAX, "Library too large");
            pocket_snapshot::read_value(f, n)?
        }
        Err(e) if !recover && e.kind() == std::io::ErrorKind::NotFound => Library::default(),
        Err(e) => return Err(e.into()),
    };
    if recover {
        fs::rename(pending, dir.join(DATABASE)).context("Recovering ActSync library")?;
    }
    Ok((dir, lock, db))
}

// Prepare a complete host revision before the corresponding CEDB write.
// Each guest store commits independently. Publish its links before touching
// the next one so a failed collection can be retried without losing progress.
fn stage(dir: &Path, db: &Library) -> Result<Prepared> {
    ensure!(
        db.records.len() <= MAX_RECORDS && pocket_snapshot::value_len(db)? <= MAX,
        "ActSync library full"
    );
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    pocket_snapshot::write_value(&mut tmp, db)?;
    tmp.as_file().sync_all()?;
    Ok(Prepared {
        file: tmp,
        destination: dir.join(DATABASE),
    })
}

struct Prepared {
    file: tempfile::NamedTempFile,
    destination: std::path::PathBuf,
}

impl Prepared {
    fn publish(self) -> Result<()> {
        let committed = self.destination.with_file_name(COMMITTED);
        // open_library recovered any pending commit under the same exclusive lock.
        // A regular same-directory rename also works on hosts without hard links.
        match committed.symlink_metadata() {
            Ok(_) => anyhow::bail!("Pending ActSync commit already exists"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        self.file
            .persist(&committed)
            .context("Committing ActSync library")?;
        fs::rename(committed, self.destination).context("Publishing ActSync library")?;
        Ok(())
    }
}

fn persist(dir: &Path, db: &Library) -> Result<()> {
    // A standalone import has no device write to recover.
    stage(dir, db)?
        .file
        .persist(dir.join(DATABASE))
        .context("Saving ActSync library")?;
    Ok(())
}

pub(super) enum Action<'a> {
    Inspect,
    Import(&'a Path),
    ImportVcards(&'a str),
    Export(&'a Path),
    Sync,
}

// A missing host database must not consume another CE partnership slot.
// Never adopt a foreign host, even if its ID matches a stale local copy.
fn partnership(
    registry: &pocket_kernel::registry::Registry,
    saved: u32,
    slots: [u32; 2],
    profile: &str,
) -> Result<(u32, u32)> {
    let current = registry.value(PARTNERS, "PCur");
    let mut free = None;
    let mut owned = None;
    let mut unrecognized = false;
    for index in 1..=2 {
        let path = format!(r"{PARTNERS}\P{index}");
        match (registry.value(&path, "PId"), registry.value(&path, "PName")) {
            (Some(Dword(id)), Some(Sz(name))) if id != 0 && name == "PocketHLE" => {
                if !slots.contains(&id) {
                    unrecognized = true;
                } else if saved == id {
                    return Ok((index, id));
                } else if owned.is_none() || current == Some(Dword(index)) {
                    owned = Some((index, id));
                }
            }
            (None | Some(Dword(0)), None) if free.is_none() => free = Some(index),
            _ => {}
        }
    }
    if let Some(pair) = owned {
        return Ok(pair);
    }
    ensure!(
        !unrecognized,
        "Replication agent did not recognize the saved partnership"
    );
    let index = free.context("Both guest partnership slots are occupied")?;
    loop {
        let id = std::collections::hash_map::RandomState::new().hash_one(profile) as u32;
        if id != 0 && !slots.contains(&id) {
            return Ok((index, id));
        }
    }
}

impl Device {
    fn bind(&self, saved: u32, slots: [u32; 2], profile: &str) -> Result<u32> {
        let mut registry = self.registry.process_view();
        let base = registry.isolated_copy();
        let (i, id) = partnership(&base, saved, slots, profile)?;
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
        let path = format!(r"{PARTNERS}\P{i}");
        ensure!(
            staged.set_value(&path, "PId", Dword(id))
                && staged.set_value(&path, "PName", Sz("PocketHLE".into()))
                && staged.set_value(PARTNERS, "PCur", Dword(i))
                && registry.commit_isolated_persistent(&base, &staged),
            "Cannot save guest partnership"
        );
        Ok(id)
    }

    fn sync_vfs(&self) -> pocket_kernel::vfs::Vfs {
        let mut vfs = pocket_kernel::vfs::Vfs::default();
        vfs.inherit_namespace(&self.mounts);
        vfs.attach_shared_context(self.shared.clone());
        vfs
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
        // Include library and registry errors in the native status exchange.
        let ui = client.as_ref().map(|c| c.ui.clone());
        let sync = ui
            .as_ref()
            .filter(|_| matches!(action, Action::Sync))
            .map(|ui| ui.begin());
        let (root, profile) = self.library.as_ref().context("Missing library")?;
        let (dir, _lock, mut db) = open_library(root, profile)?;
        let dir = dir.as_path();
        counts.last_sync_ms = db.last_sync_ms;
        counts.local = Some(native::counts(&db.records));
        let mut prefix = String::new();
        let incoming = match action {
            Action::Inspect => {
                counts.remote = [None; 4];
                let contacts = self.contact_count();
                let other = native::inspect(&mut self.sync_vfs());
                if let Ok(count) = &contacts {
                    counts.remote[0] = *count;
                }
                if let Ok(counts_by_kind) = &other {
                    counts.remote[1..].copy_from_slice(&counts_by_kind.map(Some));
                }
                contacts?;
                other?;
                return Ok(String::new());
            }
            Action::Export(path) if formats::extension(path) == "zip" => {
                return formats::archive(path, &db);
            }
            Action::Export(path) => return formats::export(path, &db.records),
            Action::ImportVcards(cards) => Some(formats::parse_format("vcf", cards)?),
            Action::Import(path) => {
                let data = super::dock::read_local(path, LIMIT)?;
                let incoming = parse(
                    path,
                    std::str::from_utf8(&data).context("Expected UTF-8 data")?,
                )?;
                Some(incoming)
            }
            Action::Sync => None,
        };
        if let Some(incoming) = incoming {
            prefix = format!("Imported {} locally. ", incoming.len());
            import_records(&mut db.records, incoming)?;
            persist(dir, &db)?;
            counts.local = Some(native::counts(&db.records));
            if client.is_none() || self.restored {
                return Ok(prefix);
            }
        }
        let client = client
            .filter(|c| c.connected())
            .context("Enable ActSync first")?;
        // An import enters the sync phase only after it has been saved locally.
        let sync = sync.unwrap_or_else(|| client.ui.begin());
        let mut vfs = self.sync_vfs();
        let slots = client
            .slots
            .context("File channel only. Install the ROM sync components for synchronization")?;
        let id = match client.bound {
            Some(id) => id,
            None => {
                let id = self.bind(db.machine.id, slots, profile)?;
                client.bound = Some(id);
                id
            }
        };
        if db.machine.id != id {
            db.native = Default::default();
            db.machine = Machine {
                id,
                ..Default::default()
            };
            db.last_sync_ms = None;
            persist(dir, &db)?;
        }

        counts.remote = [None; 4];
        let mut conflicts = 0;
        if let Some(path) = &self.contacts {
            let (n, size) = contacts::commit(path, &mut db, |db| stage(dir, db))?;
            conflicts += n;
            counts.remote[0] = Some(size);
            counts.local = Some(native::counts(&db.records));
        }
        let report = native::commit(&mut vfs, &mut db, |db, report| {
            if conflicts == 0 && report.conflicts == 0 && report.skipped == 0 {
                db.last_sync_ms = Some(std::time::UNIX_EPOCH.elapsed()?.as_millis() as u64);
            }
            stage(dir, db)
        })?;
        counts.remote[1..].copy_from_slice(&report.counts.map(Some));
        conflicts += report.conflicts;
        let success = conflicts == 0 && report.skipped == 0;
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

fn import_records(records: &mut Records, incoming: Records) -> Result<()> {
    for (id, raw) in &incoming {
        if id.ends_with(".vcf") && formats::field(raw, "UID").is_none_or(str::is_empty) {
            ensure!(
                records.get(id).is_none_or(|current| current == raw),
                "A contact without a UID has changed. Export the current contact before editing it"
            );
        }
    }
    records.extend(incoming);
    Ok(())
}

// Resolve only one-to-one projections. No row wins by enumeration order.
#[derive(Default)]
struct Candidates<T>(BTreeMap<Fingerprint, (Vec<String>, Vec<T>)>);

impl<T> Candidates<T> {
    fn add(&mut self, revision: Fingerprint, id: &str) {
        self.0.entry(revision).or_default().0.push(id.to_owned());
    }

    fn observe(&mut self, revision: Fingerprint, row: T) -> bool {
        if let Some((_, rows)) = self.0.get_mut(&revision) {
            rows.push(row);
            return true;
        }
        false
    }

    fn resolve(
        self,
        blocked: &mut BTreeSet<String>,
        mut pair: impl FnMut(String, T, Fingerprint),
    ) -> usize {
        let mut conflicts = 0;
        for (revision, (mut ids, mut rows)) in self.0 {
            if rows.is_empty() {
                continue;
            }
            if ids.len() == 1 && rows.len() == 1 {
                pair(ids.remove(0), rows.remove(0), revision);
            } else {
                blocked.extend(ids);
                conflicts += rows.len();
            }
        }
        conflicts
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
    fn recover_only_recognized_partnerships_for_this_host() -> Result<()> {
        let mut reg = pocket_kernel::registry::Registry::new();
        for index in 1..=2 {
            let path = format!(r"{PARTNERS}\P{index}");
            assert!(reg.create_key(&path));
            assert!(reg.set_value(&path, "PId", Dword(index)));
            assert!(reg.set_value(&path, "PName", Sz("PocketHLE".into())));
        }
        assert!(reg.set_value(PARTNERS, "PCur", Dword(2)));
        assert_eq!(partnership(&reg, 0, [1, 2], "image")?, (2, 2));
        assert_eq!(partnership(&reg, 1, [1, 2], "image")?, (1, 1));
        assert!(partnership(&reg, 1, [0, 0], "image").is_err());
        for index in 1..=2 {
            assert!(reg.set_value(
                &format!(r"{PARTNERS}\P{index}"),
                "PName",
                Sz("Other".into())
            ));
        }
        assert!(partnership(&reg, 1, [1, 2], "image").is_err());
        Ok(())
    }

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
        let error = open_library(root, "CE").err().context("Lock not held")?;
        assert_eq!(error.to_string(), "ActSync library busy");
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
    fn contact_sync_propagates_deletions_only_for_unchanged_pairs() -> Result<()> {
        use pocket_kernel::cedb::ContactStore;
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("contacts.json");
        let mut machine = Machine::default();
        let card = "BEGIN:VCARD\nUID:1\nFN:Pat\nTEL:123\nEND:VCARD\n";
        let mut records = parse(Path::new("x.vcf"), card)?;
        let mut guest = ContactStore::default();
        guest.path = Some(path.clone());
        assert_eq!(contacts::sync(&path, &mut machine, &mut records)?, (0, 1));
        guest.update(|db| {
            db.records.clear();
            Some(())
        })?;
        let original = records.clone();
        *records.values_mut().next().unwrap() = card.replace("123", "456");
        assert_eq!(contacts::sync(&path, &mut machine, &mut records)?, (1, 0));
        assert!(records.values().next().unwrap().contains("456"));

        records = original.clone();
        assert_eq!(contacts::sync(&path, &mut machine, &mut records)?, (0, 0));
        assert!(records.is_empty() && machine.contacts.is_empty() && machine.baseline.is_empty());

        records = original;
        assert_eq!(contacts::sync(&path, &mut machine, &mut records)?, (0, 1));
        records.clear();
        assert_eq!(contacts::sync(&path, &mut machine, &mut records)?, (0, 0));
        assert!(guest.snapshot()?.records.is_empty());
        Ok(())
    }

    #[test]
    fn missing_contact_store_does_not_delete_library_cards() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("contacts.json");
        let mut machine = Machine::default();
        let mut records = parse(Path::new("x.vcf"), "BEGIN:VCARD\nFN:Pat\nEND:VCARD\n")?;
        contacts::sync(&path, &mut machine, &mut records)?;
        fs::remove_file(&path)?;
        records.extend(parse(
            Path::new("new.vcf"),
            "BEGIN:VCARD\nFN:Sam\nEND:VCARD\n",
        )?);
        for _ in 0..2 {
            assert_eq!(contacts::sync(&path, &mut machine, &mut records)?, (1, 0));
            assert_eq!(records.len(), 2);
            assert!(!path.exists());
        }
        Ok(())
    }

    #[test]
    fn ambiguous_contact_does_not_bind_or_push_duplicates() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("contacts.json");
        let card = "BEGIN:VCARD\nUID:1\nFN:Pat\nTEL:123\nEND:VCARD\n";
        let mut records = parse(Path::new("x.vcf"), card)?;
        contacts::sync(&path, &mut Machine::default(), &mut records)?;
        records.extend(parse(Path::new("x.vcf"), &card.replace("UID:1", "UID:2"))?);
        let mut machine = Machine::default();
        for _ in 0..2 {
            assert_eq!(contacts::sync(&path, &mut machine, &mut records)?, (1, 1));
            assert!(machine.contacts.is_empty());
            assert_eq!(records.len(), 2);
        }
        Ok(())
    }

    #[test]
    fn anonymous_edit_roundtrips_and_rejects_stale_input_atomically() -> Result<()> {
        use pocket_kernel::cedb::{ContactStore, GIVEN_NAME};
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("contacts.json");
        let file = tmp.path().join("export.vcf");
        let original = "BEGIN:VCARD\nFN:Pat\nTEL:123\nEND:VCARD\n";
        let mut records = parse(&file, original)?;
        let mut machine = Machine::default();
        contacts::sync(&path, &mut machine, &mut records)?;
        let mut guest = ContactStore::default();
        guest.path = Some(path.clone());
        guest.update(|db| {
            db.records
                .values_mut()
                .next()?
                .insert(GIVEN_NAME, "Patti".encode_utf16().collect());
            Some(())
        })?;
        contacts::sync(&path, &mut machine, &mut records)?;
        formats::export(&file, &records)?;
        let exported = parse(&file, &fs::read_to_string(&file)?)?;
        assert_eq!(exported, records);
        import_records(&mut records, exported)?;
        let stale = format!("{original}BEGIN:VCARD\nFN:Other\nEND:VCARD\n");
        assert!(import_records(&mut records, parse(&file, &stale)?).is_err());
        assert_eq!(records.len(), 1);
        assert!(records.values().next().unwrap().contains("FN:Patti"));
        assert_eq!(contacts::sync(&path, &mut machine, &mut records)?, (0, 1));
        Ok(())
    }

    #[test]
    fn ambiguous_guest_contacts_never_claim_a_single_host_card() -> Result<()> {
        use pocket_kernel::cedb::{ContactStore, GIVEN_NAME};
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("contacts.json");
        let mut guest = ContactStore::default();
        guest.path = Some(path.clone());
        guest.update(|db| {
            for oid in [2, 3] {
                db.records
                    .insert(oid, [(GIVEN_NAME, "Pat".encode_utf16().collect())].into());
            }
            db.next_oid = 3;
            Some(())
        })?;
        let mut records = parse(Path::new("one.vcf"), "BEGIN:VCARD\nFN:Pat\nEND:VCARD\n")?;
        let mut machine = Machine::default();
        for _ in 0..2 {
            assert_eq!(contacts::sync(&path, &mut machine, &mut records)?, (2, 2));
            assert!(machine.contacts.is_empty() && machine.baseline.is_empty());
            assert_eq!(records.len(), 1);
        }
        Ok(())
    }

    #[test]
    fn interrupted_publication_restores_only_verified_commits() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let (dir, lock, mut db) = open_library(tmp.path(), "device")?;
        persist(&dir, &db)?;
        db.last_sync_ms = Some(42);
        stage(&dir, &db)?.file.persist(dir.join(COMMITTED))?;
        db.last_sync_ms = Some(99);
        assert!(stage(&dir, &db)?.publish().is_err());
        drop(lock);
        let (_, lock, recovered) = open_library(tmp.path(), "device")?;
        assert_eq!(recovered.last_sync_ms, Some(42));
        assert!(!dir.join(COMMITTED).exists());
        let saved = fs::read(dir.join(DATABASE))?;
        fs::write(dir.join(COMMITTED), b"bad")?;
        drop(lock);
        assert!(open_library(tmp.path(), "device").is_err());
        assert_eq!(fs::read(dir.join(DATABASE))?, saved);
        Ok(())
    }

    #[test]
    fn failed_host_staging_cannot_publish_guest_contacts() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("contacts.json");
        let mut db = Library {
            records: parse(Path::new("one.vcf"), "BEGIN:VCARD\nFN:Pat\nEND:VCARD\n")?,
            ..Default::default()
        };
        let result = contacts::commit(&path, &mut db, |db| stage(&tmp.path().join("missing"), db));
        assert!(result.is_err());
        assert!(!path.exists());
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
                assert_eq!(contacts::sync(&path, &mut machine, &mut records)?, (0, 1));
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
            assert_eq!(contacts::sync(&path, &mut machine, &mut records)?.0, 0);
        }
        store.update(|db| {
            assert_eq!(db.records.len(), 1);
            db.records
                .values_mut()
                .next()?
                .insert(GIVEN_NAME, "Thomas".encode_utf16().collect());
            Some(())
        })?;
        contacts::sync(&path, &mut machine, &mut records)?;
        let card = records.values().next().unwrap();
        assert_eq!(formats::field(card, "FN"), Some("Thomas"));
        assert_eq!(formats::field(card, "EMAIL"), Some("user@example.org"));
        Ok(())
    }
}
