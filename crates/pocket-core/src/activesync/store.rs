//! One local collection, with separate change tracking for each guest installation.
use super::{Client, Device};
use anyhow::{ensure, Context, Result};
use pocket_kernel::registry::RegistryValue::{Dword, Sz};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    hash::BuildHasher,
    io::Read,
    path::Path,
};

mod contacts;
mod formats;
mod native;
use formats::{key, parse};
const LIMIT: usize = 8 * 1024 * 1024;
const MAX: u64 = 64 * 1024 * 1024;
const PARTNERS: &str = r"HKLM\Software\Microsoft\Windows CE Services\Partners";
type Records = BTreeMap<String, String>;

#[derive(Default, Serialize, Deserialize)]
struct Library {
    records: Records,
    devices: BTreeMap<String, Machine>,
    native: BTreeMap<String, native::History>,
}
#[derive(Default, Serialize, Deserialize)]
struct Machine {
    id: u32,
    baseline: BTreeMap<String, Fingerprint>,
    contacts: BTreeMap<u32, String>,
}

fn persist(dir: &Path, db: &Library) -> Result<()> {
    ensure!(
        db.records.len() <= 10000 && pocket_snapshot::value_len(db)? <= MAX,
        "ActiveSync library full"
    );
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    pocket_snapshot::write_value(&mut tmp, db)?;
    tmp.as_file().sync_all()?;
    tmp.persist(dir.join("library-v2.bin"))?;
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

    pub(super) fn exchange(
        &self,
        action: Action,
        client: Option<&mut Client>,
        counts: &mut super::dock::Counts,
    ) -> Result<String> {
        let (dir, profile) = self.library.as_ref().context("Missing library")?;
        fs::create_dir_all(dir)?;
        ensure!(
            !dir.symlink_metadata()?.is_symlink(),
            "Invalid ActiveSync directory"
        );
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("sync.lock"))?;
        lock.try_lock().context("ActiveSync library busy")?;
        let mut db: Library = match File::open(dir.join("library-v2.bin")) {
            Ok(f) => {
                let n = f.metadata()?.len();
                ensure!(n <= MAX, "Library too large");
                pocket_snapshot::read_value(f, n)?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let old = dir.join("library-v1.bin");
                if old.try_exists()? {
                    let f = File::open(old)?;
                    let n = f.metadata()?.len();
                    ensure!(n <= MAX, "Library too large");
                    let (records, mut devices): (Records, BTreeMap<String, Machine>) =
                        pocket_snapshot::read_value(f, n)?;
                    for machine in devices.values_mut() {
                        machine.baseline.retain(|id, _| id.ends_with(".vcf"));
                    }
                    Library {
                        records,
                        devices,
                        ..Default::default()
                    }
                } else {
                    Library::default()
                }
            }
            Err(e) => return Err(e.into()),
        };
        counts.local = Some(native::counts(&db.records));
        let mut prefix = String::new();
        let deletions = matches!(action, Action::SyncDeletions);
        match action {
            Action::Inspect => return Ok(String::new()),
            Action::Export(path) => return formats::export(path, &db.records),
            Action::Import(path) | Action::Remove(path) => {
                let mut data = String::new();
                let file = File::open(path)?;
                ensure!(file.metadata()?.is_file(), "Select a regular file");
                file.take(LIMIT as u64 + 1).read_to_string(&mut data)?;
                let incoming = parse(path, &data)?;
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
                        "Removed {} locally. Confirm Sync deletions on each device.",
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
            .context("Enable ActiveSync first")?;
        let mut vfs = pocket_kernel::vfs::Vfs::default();
        vfs.inherit_namespace(&self.mounts);
        vfs.attach_shared_context(self.shared.clone());
        let slots = client.slots.context(
            "File channel only. Install the ActiveSync ROM components for synchronization",
        )?;
        // A newly imported image may reuse the catalogue ID of a deleted one.
        let fresh = db.devices.get(profile).is_none_or(|m| {
            !(1..=2).any(|i| {
                self.registry.value(&format!(r"{PARTNERS}\P{i}"), "PId") == Some(Dword(m.id))
            })
        });
        if fresh {
            db.native.remove(profile);
            let id = loop {
                let n = std::collections::hash_map::RandomState::new().hash_one(profile) as u32;
                if n != 0 && !db.devices.values().any(|d| d.id == n) {
                    break n;
                }
            };
            db.devices.insert(
                profile.clone(),
                Machine {
                    id,
                    ..Default::default()
                },
            );
            persist(dir, &db)?;
        }
        let machine = db.devices.get_mut(profile).context("Missing partnership")?;
        if client.bound != Some(machine.id) {
            self.bind(machine.id, slots)?;
            client.bound = Some(machine.id);
        }

        let sync = client.ui.begin();
        let mut conflicts = 0;
        if let Some(path) = &self.contacts {
            let (n, size) = contacts::sync(path, machine, &mut db.records, deletions)?;
            conflicts += n;
            counts.remote[0] = Some(size);
        }
        let report = native::sync(
            &mut vfs,
            machine.id,
            db.native.entry(profile.clone()).or_default(),
            &mut db.records,
            deletions,
        )?;
        counts.remote[1..].copy_from_slice(&report.counts.map(Some));
        conflicts += report.conflicts;
        persist(dir, &db)?;
        counts.local = Some(native::counts(&db.records));
        sync.complete(conflicts == 0 && report.skipped == 0);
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
