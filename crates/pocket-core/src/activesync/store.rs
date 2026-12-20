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
use formats::{key, parse};
const LIMIT: usize = 8 * 1024 * 1024;
const MAX: u64 = 64 * 1024 * 1024;
const PARTNERS: &str = r"HKLM\Software\Microsoft\Windows CE Services\Partners";
type Records = BTreeMap<String, String>;

#[derive(Default, Serialize, Deserialize)]
struct Library {
    records: Records,
    devices: BTreeMap<String, Machine>,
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
    tmp.persist(dir.join("library-v1.bin"))?;
    Ok(())
}

pub(super) enum Action<'a> {
    Import(&'a Path),
    Export(&'a Path),
    Sync,
}

impl Device {
    fn bind(&self, id: u32, slots: [u32; 2]) -> Result<()> {
        let mut registry = self.registry.process_view();
        let base = registry.isolated_copy();
        let mut staged = base.isolated_copy();
        // repllog advertises partner IDs only when a replication object exists.
        ensure!(
            staged.create_key(r"HKLM\Windows CE Services\Synchronization\Objects\Contacts"),
            "Cannot register contact store"
        );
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
        if existing.is_some() && base.value(PARTNERS, "PCur") == Some(Dword(i)) {
            return Ok(());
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

    pub(super) fn exchange(&self, action: Action, client: Option<&mut Client>) -> Result<String> {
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
        let mut db: Library = match File::open(dir.join("library-v1.bin")) {
            Ok(f) => {
                let n = f.metadata()?.len();
                ensure!(n <= MAX, "Library too large");
                pocket_snapshot::read_value(f, n)?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Library::default(),
            Err(e) => return Err(e.into()),
        };
        let mut prefix = String::new();
        match action {
            Action::Export(path) => return formats::export(path, &db.records),
            Action::Import(path) => {
                let mut data = String::new();
                let file = File::open(path)?;
                ensure!(file.metadata()?.is_file(), "Select a regular file");
                file.take(LIMIT as u64 + 1).read_to_string(&mut data)?;
                let incoming = parse(path, &data)?;
                prefix = format!("Imported {} locally. ", incoming.len());
                db.records.extend(incoming);
                persist(dir, &db)?;
                if client.is_none() {
                    return Ok(prefix);
                }
            }
            Action::Sync => {}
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

        let mut conflicts = 0;
        if let Some(path) = &self.contacts {
            conflicts += contacts::sync(path, machine, &mut db.records)?;
        }
        let folder = if self.image.is_some() {
            r"\ActiveSync"
        } else {
            r"\Flash Disk\ActiveSync"
        };
        conflicts += files(&mut vfs, client, folder, machine, &mut db.records)?;
        persist(dir, &db)?;
        Ok(format!(
            "{prefix}Connected · {} records · {conflicts} conflicts",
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

fn files(
    vfs: &mut pocket_kernel::vfs::Vfs,
    client: &mut Client,
    folder: &str,
    machine: &mut Machine,
    records: &mut Records,
) -> Result<usize> {
    if vfs.list_dir(folder).is_none() {
        vfs.create_directory(folder)
            .map_err(|e| anyhow::anyhow!("Cannot create {folder} ({e})"))?;
    }
    let mut found = BTreeMap::new();
    let mut total = 0;
    for (name, size, is_dir) in vfs
        .list_dir(folder)
        .context("Cannot list exchange folder")?
    {
        if is_dir || !matches!(formats::extension(Path::new(&name)).as_str(), "ics" | "eml") {
            continue;
        }
        ensure!(
            !name.contains(['\\', '/', ':']) && size <= LIMIT as u64,
            "Invalid exchange file"
        );
        let path = format!(r"{folder}\{name}");
        ensure!(found.len() < 10000, "Too many client records");
        let bytes = client.read(&path, LIMIT)?;
        total += bytes.len();
        ensure!(total <= MAX as usize, "Exchange folder too large");
        let mut items = parse(Path::new(&name), std::str::from_utf8(&bytes)?)?;
        ensure!(items.len() == 1, "Use one item per guest file");
        let (k, text) = items.pop_first().context("Empty item")?;
        ensure!(
            found.insert(k, (path, text)).is_none(),
            "Duplicate client UID"
        );
    }
    let mut conflicts = 0;
    for (k, (path, text)) in &found {
        let local = records.entry(k.clone()).or_insert_with(|| text.clone());
        match change(
            machine.baseline.get(k),
            fingerprint(local),
            fingerprint(text),
        ) {
            Change::Conflict => {
                conflicts += 1;
                continue;
            }
            Change::Pull => local.clone_from(text),
            Change::Push => {
                ensure!(
                    parse(
                        Path::new(path),
                        std::str::from_utf8(&client.read(path, LIMIT)?)?
                    )? == BTreeMap::from([(k.clone(), text.clone())]),
                    "Client changed during sync"
                );
                vfs.write_file_atomic(path, local.as_bytes(), false)
                    .map_err(|e| anyhow::anyhow!("CE update failed ({e})"))?;
            }
            Change::Equal => {}
        }
        machine.baseline.insert(k.clone(), fingerprint(local));
    }
    for (k, data) in records {
        if !k.ends_with(".vcf") && !found.contains_key(k) {
            if machine.baseline.contains_key(k) {
                conflicts += 1;
                continue;
            }
            ensure!(key(data)? == *k, "Inconsistent record identity");
            client.create(&format!(r"{folder}\{k}"), data.as_bytes())?;
            machine.baseline.insert(k.clone(), fingerprint(data));
        }
    }
    Ok(conflicts)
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
            assert_eq!(contacts::sync(&path, &mut machine, &mut records)?, 0);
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
