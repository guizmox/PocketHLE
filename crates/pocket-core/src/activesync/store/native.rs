//! The native stores share the guest system volume. Never edit its backing
//! file directly or hold its lock across RAPI calls.
use super::{
    formats::{field, key},
    Fingerprint, Records,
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
fn decode(kind: Kind, p: &Properties, uid: &str, base: Option<&str>) -> Result<String> {
    match kind {
        Mail => mail::decode(p, uid),
        _ => calendar::decode(kind, p, uid, base),
    }
}

pub(super) fn sync(
    vfs: &mut Vfs,
    device: u32,
    history: &mut History,
    records: &mut Records,
) -> Result<Report> {
    let mut store = Store::default();
    store
        .edit(vfs, [0; 16], |vol| {
            let result = merge(vol, device, history, records);
            let dirty = result.as_ref().is_ok_and(|r| r.dirty);
            Ok((result, dirty))
        })
        .map_err(|code| anyhow::anyhow!("CE object store error {code}"))?
}

fn merge(
    v: &mut Volume,
    device: u32,
    history: &mut History,
    records: &mut Records,
) -> Result<Report> {
    let mut report = Report::default();
    let mut known = BTreeSet::new();
    for (id, link) in history.iter_mut() {
        let kind = kind_of(id).context("Unknown PIM record type")?;
        known.insert((link.db, link.oid));
        let raw = records.get_mut(id).context("Missing local PIM item")?;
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
        let Ok(current) = decode(kind, row, &uid, Some(raw)) else {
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
                *raw = current;
                link.revision = guest;
            }
            super::Change::Push => {
                for k in remote.keys() {
                    row.remove(k);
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
    // only when there is exactly one local candidate.
    let mut pending = BTreeMap::new();
    let mut blocked = BTreeSet::new();
    for (id, raw) in records.iter() {
        let Some(kind) = kind_of(id) else { continue };
        if history.contains_key(id) {
            continue;
        }
        if let Ok(p) = encode(kind, raw) {
            pending
                .entry(revision(&p)?)
                .and_modify(|v| *v = None)
                .or_insert(Some(id.clone()));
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
            let Ok(raw) = decode(kind, row, &uid, None) else {
                report.skipped += 1;
                continue;
            };
            let Ok(p) = encode(kind, &raw) else {
                report.skipped += 1;
                continue;
            };
            let revision = revision(&p)?;
            let id = pending.remove(&revision).flatten().unwrap_or(key(&raw)?);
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
                ensure!(records.len() < 10000, "ActiveSync library full");
                records.insert(id.clone(), raw);
            }
            history.insert(id, Link { oid, db, revision });
        }
    }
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
    fn inbox_is_shared_without_duplicate_messages_or_silent_replacement() -> Result<()> {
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
        assert!(sync(&mut vfs, 1, &mut History::new(), &mut items).is_err());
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
            EVENT.replace("UID:1", "RRULE:FREQ=DAILY"),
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
