//! The native stores share the guest system volume. Never edit its backing
//! file directly or hold its lock across RAPI calls.
use super::{
    formats::{field, key},
    Candidates, Fingerprint, Records,
};
use anyhow::{ensure, Context, Result};
use pocket_kernel::{
    cedb::generic::{modified_now, Database, Properties, Sort, Store, Value, Volume},
    vfs::Vfs,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

mod calendar;
mod mail;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Event,
    Task,
    Mail,
}
use Kind::*;

#[derive(Serialize, Deserialize)]
pub(super) struct Link {
    oid: u32,
    db: u32,
    revision: Fingerprint,
}
pub(super) type History = BTreeMap<String, Link>;

#[derive(Default)]
pub(super) struct Report {
    pub conflicts: usize,
    pub skipped: usize,
    pub counts: [usize; 3],
    dirty: bool,
}

pub(super) const EVENTS: &str = "Appointments Database";
pub(super) const TASKS: &str = "Tasks Database";
fn name(kind: Kind) -> &'static str {
    match kind {
        Event => EVENTS,
        Task => TASKS,
        Mail => mail::MESSAGES,
    }
}
pub(super) fn counts(records: &Records) -> [usize; 4] {
    let mut result = [0; 4];
    for key in records.keys() {
        let index = match kind_of(key) {
            Some(Event) => 1,
            Some(Task) => 2,
            Some(Mail) => 3,
            None if key.ends_with(".vcf") => 0,
            None => continue,
        };
        result[index] += 1;
    }
    result
}
fn kind_of(key: &str) -> Option<Kind> {
    match key.split_once('-')?.0 {
        "event" => Some(Event),
        "task" => Some(Task),
        "mail" => Some(Mail),
        _ => None,
    }
}
fn find(v: &Volume, name: &str) -> Option<u32> {
    v.databases
        .iter()
        .find(|(_, d)| d.name.eq_ignore_ascii_case(name))
        .map(|(&id, _)| id)
}
fn alloc(v: &mut Volume) -> Result<u32> {
    v.alloc_oid().context("CE object IDs exhausted")
}
fn database(v: &mut Volume, name: &str, kind: u32, keys: &[u32]) -> Result<u32> {
    if let Some(id) = find(v, name) {
        return Ok(id);
    }
    let id = alloc(v)?;
    let sorts = keys
        .iter()
        .map(|&key| Sort {
            properties: vec![(key, 0)],
            ..Default::default()
        })
        .collect();
    v.databases.insert(
        id,
        Database {
            name: name.into(),
            kind,
            sorts,
            modified: modified_now(),
            ..Default::default()
        },
    );
    Ok(id)
}
fn text(s: &str) -> Value {
    Value::Text(s.encode_utf16().collect())
}
fn string(p: &Properties, id: u32) -> Result<String> {
    match p.get(&id) {
        Some(Value::Text(s)) => Ok(String::from_utf16(s)?),
        None => Ok(String::new()),
        _ => anyhow::bail!("Invalid PIM text"),
    }
}
fn encode(kind: Kind, raw: &str) -> Result<Properties> {
    match kind {
        Mail => mail::encode(raw),
        _ => calendar::encode(kind, raw),
    }
}
fn decode(
    vfs: &mut Vfs,
    kind: Kind,
    p: &Properties,
    uid: &str,
    base: Option<&str>,
) -> Result<String> {
    match kind {
        Mail => mail::decode(vfs, p, uid, base),
        _ => calendar::decode(kind, p, uid, base),
    }
}

pub(super) fn inspect(vfs: &mut Vfs) -> Result<[usize; 3]> {
    let volume = Store::default()
        .snapshot(vfs, [0; 16])
        .map_err(|code| anyhow::anyhow!("CE object store error {code}"))?;
    Ok(device_counts(&volume))
}

fn device_counts(vol: &Volume) -> [usize; 3] {
    [Event, Task, Mail].map(|kind| {
        let Some(id) = find(vol, name(kind)) else {
            return 0;
        };
        let rows = &vol.databases[&id].records;
        if kind == Mail {
            rows.values().filter(|row| mail::inbox(row)).count()
        } else {
            rows.len()
        }
    })
}

#[cfg(test)]
fn sync(
    vfs: &mut Vfs,
    device: u32,
    history: &mut History,
    records: &mut Records,
    deletions: bool,
) -> Result<Report> {
    let dir = tempfile::tempdir()?;
    let mut db = super::Library {
        native: std::mem::take(history),
        records: std::mem::take(records),
        ..Default::default()
    };
    db.machine.id = device;
    let result = commit(vfs, &mut db, deletions, |db, _| {
        super::stage(dir.path(), db)
    });
    *history = db.native;
    *records = db.records;
    result
}

pub(super) fn commit(
    vfs: &mut Vfs,
    library: &mut super::Library,
    deletions: bool,
    prepare: impl FnOnce(&mut super::Library, &Report) -> Result<super::Prepared>,
) -> Result<Report> {
    let mut store = Store::default();
    let mut created = Vec::new();
    let result = store
        .edit(vfs, [0; 16], |vol, vfs| {
            let result = (|| {
                let device = library.machine.id;
                let history = &mut library.native;
                let records = &mut library.records;
                let deleted = deletions && reconcile(vol, device, history, records, vfs)?;
                let mut r = merge_volume(vol, device, history, records, vfs, &mut created)?;
                r.dirty |= deleted;
                r.counts = device_counts(vol);
                let prepared = prepare(library, &r)?;
                Ok((r, prepared))
            })();
            let dirty = result.as_ref().is_ok_and(|(r, _)| r.dirty);
            Ok((result, dirty))
        })
        .map_err(|code| anyhow::anyhow!("CE object store error {code}"))
        .and_then(|r| r);
    if result.is_err() {
        for file in created {
            vfs.delete_file(&file);
        }
    }
    let (report, prepared) = result?;
    prepared.publish()?;
    Ok(report)
}
// Absence in the local library with a surviving link is a pending delete.
// Never infer deletions from a missing database or an unpaired row.
fn reconcile(
    v: &mut Volume,
    device: u32,
    history: &mut History,
    records: &mut Records,
    vfs: &mut Vfs,
) -> Result<bool> {
    let mut done = Vec::new();
    let mut dirty = false;
    for (id, link) in history.iter() {
        let kind = kind_of(id).context("Unknown PIM type")?;
        let Some(db) = v
            .databases
            .get(&link.db)
            .filter(|d| d.name.eq_ignore_ascii_case(name(kind)))
        else {
            continue;
        };
        match (db.records.get(&link.oid), records.get(id)) {
            (Some(_), Some(_)) => continue,
            (None, None) => {}
            (None, Some(raw)) => {
                let Ok(p) = encode(kind, raw) else { continue };
                if revision(&p)? != link.revision {
                    continue;
                }
                records.remove(id);
            }
            (Some(row), None) => {
                let uid = format!("pockethle-{device}-{}", link.oid);
                let Ok(p) = decode(vfs, kind, row, &uid, None).and_then(|r| encode(kind, &r))
                else {
                    continue;
                };
                if revision(&p)? != link.revision {
                    continue;
                }
                if kind == Mail {
                    mail::remove_index(v, link.oid)?;
                }
                let db = v.databases.get_mut(&link.db).context("Missing PIM store")?;
                db.records.remove(&link.oid);
                db.modified = modified_now();
                dirty = true;
            }
        }
        done.push(id.clone());
    }
    for id in done {
        history.remove(&id);
    }
    Ok(dirty)
}
#[cfg(test)]
fn merge(
    v: &mut Volume,
    device: u32,
    history: &mut History,
    records: &mut Records,
) -> Result<Report> {
    merge_volume(
        v,
        device,
        history,
        records,
        &mut Vfs::default(),
        &mut vec![],
    )
}
fn merge_volume(
    v: &mut Volume,
    device: u32,
    history: &mut History,
    records: &mut Records,
    vfs: &mut Vfs,
    created: &mut Vec<String>,
) -> Result<Report> {
    let mut report = Report::default();
    let mut total = records.values().map(String::len).sum::<usize>();
    let mut known = BTreeSet::new();
    for (id, link) in history.iter_mut() {
        let kind = kind_of(id).context("Unknown PIM record type")?;
        known.insert((link.db, link.oid));
        let Some(raw) = records.get_mut(id) else {
            report.conflicts += 1;
            continue;
        };
        let Some(db) = v
            .databases
            .get_mut(&link.db)
            .filter(|db| db.name.eq_ignore_ascii_case(name(kind)))
        else {
            report.conflicts += 1;
            continue;
        };
        let Some(row) = db.records.get_mut(&link.oid) else {
            report.conflicts += 1;
            continue;
        };
        let uid = format!("pockethle-{device}-{}", link.oid);
        let Ok(current) = decode(vfs, kind, row, &uid, Some(raw)) else {
            report.skipped += 1;
            continue;
        };
        let Ok(local) = encode(kind, raw) else {
            report.skipped += 1;
            continue;
        };
        let Ok(remote) = encode(kind, &current) else {
            report.skipped += 1;
            continue;
        };
        let host = revision(&local)?;
        let guest = revision(&remote)?;
        match super::change(Some(&link.revision), host, guest) {
            super::Change::Conflict => {
                report.conflicts += 1;
                continue;
            }
            super::Change::Pull => {
                total = total - raw.len() + current.len();
                ensure!(total <= super::MAX as usize, "ActSync library full");
                *raw = current;
                link.revision = guest;
            }
            super::Change::Push => {
                for k in remote.keys() {
                    row.remove(k);
                }
                if kind == Mail {
                    if local.contains_key(&mail::mime::PARTS) {
                        mail::mime::install(vfs, raw, created)?;
                    }
                    if let Some(Value::U32(flags)) = row.get_mut(&0x10013) {
                        *flags = (*flags & !0x40000000)
                            | if local.contains_key(&mail::mime::PARTS) {
                                0x40000000
                            } else {
                                0
                            };
                    }
                }
                row.extend(local);
                db.modified = modified_now();
                report.dirty = true;
                link.revision = host;
            }
            super::Change::Equal => link.revision = host,
        }
    }

    // Some applications strip UIDs. Match an unpaired row by its projection
    // only when both sides have a single candidate.
    let mut pending = Candidates::default();
    let mut blocked = BTreeSet::new();
    for (id, raw) in records.iter() {
        let Some(kind) = kind_of(id) else { continue };
        if history.contains_key(id) {
            continue;
        }
        if let Ok(p) = encode(kind, raw) {
            pending.add(revision(&p)?, id);
        }
    }
    for kind in [Event, Task, Mail] {
        let Some(db) = find(v, name(kind)) else {
            continue;
        };
        for (&oid, row) in &v.databases[&db].records {
            if known.contains(&(db, oid)) || (kind == Mail && !mail::inbox(row)) {
                continue;
            }
            let uid = format!("pockethle-{device}-{oid}");
            let Ok(raw) = decode(vfs, kind, row, &uid, None) else {
                report.skipped += 1;
                continue;
            };
            let Ok(p) = encode(kind, &raw) else {
                report.skipped += 1;
                continue;
            };
            let revision = revision(&p)?;
            if pending.observe(revision, (db, oid)) {
                continue;
            }
            let id = key(&raw)?;
            if history.contains_key(&id) {
                report.conflicts += 1;
                continue;
            }
            if let Some(other) = records.get(&id) {
                if encode(kind, other).ok() != Some(p) {
                    blocked.insert(id);
                    report.conflicts += 1;
                    continue;
                }
            } else {
                ensure!(records.len() < super::MAX_RECORDS, "ActSync library full");
                total += raw.len();
                ensure!(total <= super::MAX as usize, "ActSync library full");
                records.insert(id.clone(), raw);
            }
            history.insert(id, Link { oid, db, revision });
        }
    }
    report.conflicts += pending.resolve(&mut blocked, |id, (db, oid), revision| {
        history.insert(id, Link { db, oid, revision });
    });
    for (id, raw) in records.iter() {
        let Some(kind) = kind_of(id) else { continue };
        if history.contains_key(id) || blocked.contains(id) {
            continue;
        }
        let Ok(p) = encode(kind, raw) else {
            report.skipped += 1;
            continue;
        };
        let revision = revision(&p)?;
        let (db, oid) = if kind == Mail {
            if p.contains_key(&mail::mime::PARTS) {
                mail::mime::install(vfs, raw, created)?;
            }
            mail::insert(v, p)?
        } else {
            calendar::insert(v, kind, p)?
        };
        history.insert(id.clone(), Link { oid, db, revision });
        report.dirty = true;
    }
    Ok(report)
}
fn revision(p: &Properties) -> Result<Fingerprint> {
    use sha2::{Digest, Sha256};
    let mut buf = Vec::new();
    pocket_snapshot::write_value(&mut buf, p)?;
    Ok(Sha256::digest(buf).into())
}

#[cfg(test)]
mod tests {
    use super::*;
    const EVENT:&str="BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:1\r\nSUMMARY:Lunch\r\nDTSTART;VALUE=DATE:20261221\r\nDTEND;VALUE=DATE:20261223\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    const MAIL: &str = "From: me@example.org\r\nMessage-ID: <native>\r\n\r\nHello";
    fn volume() -> Volume {
        Store::default()
            .snapshot(&mut Vfs::default(), [0; 16])
            .unwrap()
    }
    #[test]
    fn ambiguous_appointment_is_not_duplicated_or_silently_paired() -> Result<()> {
        let mut v = volume();
        calendar::insert(&mut v, Event, encode(Event, EVENT)?)?;
        let other = EVENT.replace("UID:1", "UID:2");
        let mut items = Records::from([(key(EVENT)?, EVENT.into()), (key(&other)?, other)]);
        let mut history = History::new();
        let report = merge(&mut v, 3, &mut history, &mut items)?;
        assert_eq!(report.conflicts, 1);
        assert!(!report.dirty && history.is_empty());
        assert_eq!(items.len(), 2);
        Ok(())
    }

    #[test]
    fn duplicate_guest_appointments_do_not_claim_one_local_item() -> Result<()> {
        let mut v = volume();
        for _ in 0..2 {
            calendar::insert(&mut v, Event, encode(Event, EVENT)?)?;
        }
        let mut items = Records::from([(key(EVENT)?, EVENT.into())]);
        let mut history = History::new();
        for _ in 0..2 {
            let report = merge(&mut v, 3, &mut history, &mut items)?;
            assert_eq!(report.conflicts, 2);
            assert!(!report.dirty && history.is_empty());
            assert_eq!(items.len(), 1);
        }
        Ok(())
    }

    #[test]
    fn malformed_recurrence_cannot_be_flattened() -> Result<()> {
        let mut row = encode(Event, EVENT)?;
        row.insert(0x40150041, Value::U32(1));
        assert!(decode(&mut Vfs::default(), Event, &row, "event", None).is_err());
        Ok(())
    }

    #[test]
    fn calendar_preserves_unknown_fields_and_detects_conflicts() -> Result<()> {
        let mut v = volume();
        let id = key(EVENT)?;
        let mut records = Records::from([(id.clone(), EVENT.into())]);
        let mut h = History::new();
        assert!(merge(&mut v, 1, &mut h, &mut records)?.dirty);
        let (db, oid) = (h[&id].db, h[&id].oid);
        assert!(!merge(&mut v, 1, &mut h, &mut records)?.dirty);
        let edit = |v: &mut Volume, prop, value| {
            v.databases
                .get_mut(&db)
                .unwrap()
                .records
                .get_mut(&oid)
                .unwrap()
                .insert(prop, text(value));
        };
        edit(&mut v, 0x77001f, "Keep");
        records.insert(id.clone(), EVENT.replace("Lunch", "Dinner"));
        assert!(merge(&mut v, 1, &mut h, &mut records)?.dirty);
        let row = &v.databases[&db].records[&oid];
        assert_eq!(row[&0x77001f], text("Keep"));
        assert_eq!(row[&0x37001f], text("Dinner"));
        edit(&mut v, 0x37001f, "Trip");
        records.insert(id.clone(), EVENT.into());
        assert_eq!(merge(&mut v, 1, &mut h, &mut records)?.conflicts, 1);
        assert_eq!(records[&id], EVENT);
        assert_eq!(v.databases[&db].records[&oid][&0x37001f], text("Trip"));
        v.databases.get_mut(&db).unwrap().records.remove(&oid);
        assert_eq!(merge(&mut v, 1, &mut h, &mut records)?.conflicts, 1);
        assert!(v.databases[&db].records.is_empty());
        Ok(())
    }
    #[test]
    fn inbox_repairing_prevents_duplicates_and_silent_replacement() -> Result<()> {
        let mut a = volume();
        mail::insert(&mut a, mail::encode(MAIL)?)?;
        let mut records = Records::new();
        let mut h = History::new();
        assert!(!merge(&mut a, 1, &mut h, &mut records)?.dirty);
        assert_eq!(records[&key(MAIL)?], MAIL);
        let mut b = volume();
        let mut second = History::new();
        assert!(merge(&mut b, 2, &mut second, &mut records)?.dirty);
        assert!(!merge(&mut b, 2, &mut second, &mut records)?.dirty);
        records.insert(key(MAIL)?, MAIL.replace("Hello", "Edited"));
        let conflict = merge(&mut b, 3, &mut History::new(), &mut records)?;
        assert_eq!(conflict.conflicts, 1);
        assert!(!conflict.dirty);
        assert!(merge(&mut b, 2, &mut second, &mut records)?.dirty);
        assert_eq!(
            b.databases[&find(&b, mail::MESSAGES).unwrap()]
                .records
                .len(),
            2
        );
        Ok(())
    }
    #[test]
    fn incomplete_mail_store_rolls_back_calendar_writes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut vfs = Vfs::default();
        vfs.mount_filesystem(r"\Windows", dir.path().to_path_buf());
        let mut store = Store::default();
        store
            .update(&mut vfs, [0; 16], |v| {
                database(v, mail::MESSAGES, 0x123, &[]).unwrap();
                Ok(())
            })
            .unwrap();
        let mut items = Records::from([(key(EVENT)?, EVENT.into()), (key(MAIL)?, MAIL.into())]);
        assert!(sync(&mut vfs, 1, &mut History::new(), &mut items, false).is_err());
        let v = store.snapshot(&mut vfs, [0; 16]).unwrap();
        assert_eq!(v.databases.len(), 1);
        assert!(find(&v, EVENTS).is_none());
        Ok(())
    }
    #[test]
    fn unsupported_items_never_create_partial_native_records() -> Result<()> {
        let mut v = volume();
        let mut items = Records::new();
        for raw in [
            EVENT.replace("UID:1", "RRULE:FREQ=SECONDLY"),
            MAIL.replace("From:", "Content-Type: multipart/mixed\r\nFrom:"),
        ] {
            items.insert(key(&raw)?, raw);
        }
        let r = merge(&mut v, 1, &mut History::new(), &mut items)?;
        assert_eq!(r.skipped, 2);
        assert!(!r.dirty && v.databases.is_empty());
        Ok(())
    }
}

#[cfg(test)]
mod deletion_tests {
    use super::*;
    #[test]
    fn confirmed_delete_propagates_only_unchanged_records() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut vfs = Vfs::default();
        vfs.mount_filesystem(r"\Windows", dir.path());
        let mail = "Message-ID: <delete>\r\n\r\nHello";
        let task="BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:t\r\nSUMMARY:Lunch\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
        let mut local = Records::from([(key(mail)?, mail.into()), (key(task)?, task.into())]);
        let mut h = History::new();
        sync(&mut vfs, 1, &mut h, &mut local, false)?;
        local.remove(&key(mail)?);
        let t = &h[&key(task)?];
        let mut store = Store::default();
        store
            .update(&mut vfs, [0; 16], |v| {
                v.databases.get_mut(&t.db).unwrap().records.remove(&t.oid);
                Ok(())
            })
            .unwrap();
        assert_eq!(sync(&mut vfs, 1, &mut h, &mut local, false)?.conflicts, 2);
        local.insert(key(task)?, task.replace("Lunch", "New"));
        assert_eq!(sync(&mut vfs, 1, &mut h, &mut local, true)?.conflicts, 1);
        let v = store.snapshot(&mut vfs, [0; 16]).unwrap();
        assert_eq!(
            v.databases[&find(&v, mail::MESSAGES).unwrap()]
                .records
                .len(),
            1
        );
        local.insert(key(task)?, task.into());
        assert_eq!(sync(&mut vfs, 1, &mut h, &mut local, true)?.conflicts, 0);
        assert!(h.is_empty() && local.is_empty());
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn snapshot_roundtrip_with_open_calendar_and_mail() -> Result<()> {
    use crate::snapshot::{tests::fixture, SessionSnapshot};
    use pocket_kernel::{cedb::generic::Cursor, ResumePoint};
    let dir = tempfile::tempdir()?;
    let mut source = fixture(3);
    let process = source.process.as_mut().unwrap();
    let state = &mut process.state;
    state.vfs.mount_filesystem(r"\Windows", dir.path());
    let mut records = Records::new();
    let event="BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:1\r\nSUMMARY:Lunch\r\nDTSTART:20261221T130000Z\r\nRRULE:FREQ=DAILY;COUNT=4\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    let mail=concat!("Message-ID: <native>\r\nContent-Type: multipart/mixed; boundary=X\r\n\r\n",
    "--X\r\nContent-Type: text/plain\r\n\r\nHello\r\n--X\r\nContent-Disposition: attachment; filename=test.bin\r\n",
    "Content-Type: application/octet-stream\r\nContent-Transfer-Encoding: base64\r\n\r\nYWJj\r\n--X--\r\n");
    for raw in [event, mail] {
        records.insert(key(raw)?, raw.into());
    }
    let mut history = History::new();
    sync(&mut state.vfs, 1, &mut history, &mut records, false)?;
    for link in history.values() {
        state
            .cedb
            .generic
            .open(Cursor {
                volume: [0; 16],
                database: link.db,
                record: Some(link.oid),
                autoincrement: false,
                sort: Default::default(),
            })
            .unwrap();
    }
    let saved = SessionSnapshot::capture(
        source.cpu.as_mut(),
        process,
        ResumePoint {
            main_entry: 0x11000,
            pc: 0x11000,
        },
    )?;
    let mut bytes = Vec::new();
    saved.write(&mut bytes)?;
    let mut dest = fixture(3);
    dest.process
        .as_mut()
        .unwrap()
        .state
        .vfs
        .mount_filesystem(r"\Windows", dir.path());
    dest.restore_snapshot(SessionSnapshot::read(bytes.as_slice())?)?;
    let state = &mut dest.process.as_mut().unwrap().state;
    assert_eq!(state.cedb.generic.cursors.len(), 2);
    let r = sync(&mut state.vfs, 1, &mut history, &mut records, false)?;
    assert!(!r.dirty && r.conflicts == 0 && r.skipped == 0);
    Ok(())
}
