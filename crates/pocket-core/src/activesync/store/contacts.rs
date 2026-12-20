//! Merge only the fields supported by the guest contact store. Preserve other
//! vCard lines and guest properties when changing a phone number or name.
use super::{
    change, fingerprint, formats::field, key, Candidates, Change, Fingerprint, Machine, Records,
};
use anyhow::{ensure, Context, Result};
use pocket_kernel::cedb::{ContactStore, Properties, GIVEN_NAME, MOBILE_NUMBER, SORT_NAME};
use std::path::Path;

fn fields(card: &str) -> (&str, &str) {
    (
        field(card, "FN").unwrap_or_default(),
        field(card, "TEL").unwrap_or_default(),
    )
}
fn encode(v: &str) -> String {
    v.replace('\\', "\\\\")
        .replace(',', "\\,")
        .replace(';', "\\;")
        .replace(['\r', '\n'], " ")
}
fn decode(v: &str) -> String {
    let mut out = String::new();
    let mut chars = v.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(c) = chars.next() {
                out.push(if matches!(c, 'n' | 'N') { ' ' } else { c });
            }
        } else {
            out.push(c);
        }
    }
    out
}
fn update(card: &str, name: &str, number: &str) -> String {
    let mut out = String::new();
    let mut phone = false;
    let anonymous = field(card, "UID").is_none_or(str::is_empty);
    for line in card.lines() {
        let tag = line.split([';', ':']).next().unwrap_or_default();
        if anonymous && tag.eq_ignore_ascii_case("UID") {
            continue;
        }
        if line == "END:VCARD" && anonymous {
            out.push_str(&format!("UID:{}\r\n", super::formats::contact_uid(card)));
        }
        if tag.eq_ignore_ascii_case("FN") {
            out.push_str(&format!("FN:{name}"));
        } else if tag.eq_ignore_ascii_case("TEL") && !phone {
            phone = true;
            out.push_str(&format!(
                "{}:{number}",
                line.split(':').next().unwrap_or("TEL")
            ));
        } else {
            if line == "END:VCARD" && !phone && !number.is_empty() {
                out.push_str(&format!("TEL;TYPE=CELL:{number}\r\n"));
            }
            out.push_str(line);
        }
        out.push_str("\r\n");
    }
    out
}
fn read(props: &Properties, id: u32) -> String {
    props
        .get(&id)
        .map(|v| encode(String::from_utf16_lossy(v).trim_end_matches('\0').trim()))
        .unwrap_or_default()
}
fn write(props: &mut Properties, card: &str) {
    let (name, number) = fields(card);
    let name: Vec<_> = decode(name).encode_utf16().collect();
    props.insert(GIVEN_NAME, name.clone());
    props.insert(SORT_NAME, name);
    props.insert(MOBILE_NUMBER, decode(number).encode_utf16().collect());
}

fn open(path: &Path) -> ContactStore {
    let mut store = ContactStore::default();
    store.path = Some(path.into());
    store
}

pub(super) fn count(path: &Path) -> Result<usize> {
    Ok(open(path).snapshot()?.records.len())
}

#[cfg(test)]
pub(super) fn sync(
    path: &Path,
    machine: &mut Machine,
    records: &mut Records,
    deletions: bool,
) -> Result<(usize, usize)> {
    let dir = tempfile::tempdir()?;
    let mut db = super::Library {
        machine: std::mem::take(machine),
        records: std::mem::take(records),
        ..Default::default()
    };
    let result = commit(path, &mut db, deletions, |db| super::stage(dir.path(), db));
    *machine = db.machine;
    *records = db.records;
    result
}

pub(super) fn commit(
    path: &Path,
    library: &mut super::Library,
    deletions: bool,
    prepare: impl FnOnce(&super::Library) -> Result<super::Prepared>,
) -> Result<(usize, usize)> {
    let mut store = open(path);
    let mut outcome = None;
    let written = store.update(|db| {
        let result = merge(
            db,
            &mut library.machine,
            &mut library.records,
            deletions && path.is_file(),
        )
        .and_then(|(dirty, conflicts)| Ok((dirty, conflicts, db.records.len(), prepare(library)?)));
        let dirty = result.as_ref().is_ok_and(|r| r.0);
        outcome = Some(result);
        dirty.then_some(())
    })?;
    let (_, conflicts, expected, prepared) = outcome.context("Contact store unavailable")??;
    prepared.publish()?;
    if written.is_none() {
        return Ok((conflicts, expected));
    }
    let machine = &library.machine;
    // Read back committed rows without replaying the merge or its deletions.
    let saved = store.snapshot()?;
    if conflicts == 0 {
        ensure!(
            saved.records.len() == expected
                && saved.records.iter().all(|(oid, row)| {
                    let Some(id) = machine.contacts.get(oid) else {
                        return false;
                    };
                    let name = read(row, GIVEN_NAME);
                    let number = read(row, MOBILE_NUMBER);
                    machine.baseline.get(id) == Some(&digest((&name, &number)))
                }),
            "Device contacts changed during synchronization. Sync again"
        );
    }
    Ok((conflicts, saved.records.len()))
}

// Compare the values CEDB can store, independent of vCard escaping.
fn card_digest(card: &str) -> Fingerprint {
    let (name, phone) = fields(card);
    digest((&encode(decode(name).trim()), &encode(decode(phone).trim())))
}

fn digest((name, phone): (&str, &str)) -> Fingerprint {
    fingerprint(&format!("{name}\0{phone}"))
}

fn merge(
    db: &mut pocket_kernel::cedb::Contacts,
    machine: &mut Machine,
    records: &mut Records,
    deletions: bool,
) -> Result<(bool, usize)> {
    let mut conflicts = 0;
    let mut dirty = false;
    // A missing file is not proof of an intentional deletion.
    if deletions {
        machine.contacts.retain(|oid, id| {
            let base = machine.baseline.get(id);
            let resolved = match (db.records.get(oid), records.get(id)) {
                (None, None) => true,
                (None, Some(card)) if base == Some(&card_digest(card)) => {
                    records.remove(id);
                    true
                }
                (Some(row), None)
                    if base
                        == Some(&digest((&read(row, GIVEN_NAME), &read(row, MOBILE_NUMBER)))) =>
                {
                    db.records.remove(oid);
                    dirty = true;
                    true
                }
                _ => false,
            };
            if resolved {
                machine.baseline.remove(id);
            }
            !resolved
        });
    }
    let mut index = Candidates::default();
    for (id, card) in records.iter() {
        if id.ends_with(".vcf") && !machine.baseline.contains_key(id) {
            index.add(card_digest(card), id);
        }
    }

    let mut seen = std::collections::BTreeSet::new();
    let mut pending = std::collections::BTreeSet::new();
    for (&oid, props) in &db.records {
        if !machine.contacts.contains_key(&oid)
            && index.observe(
                digest((&read(props, GIVEN_NAME), &read(props, MOBILE_NUMBER))),
                oid,
            )
        {
            pending.insert(oid);
        }
    }
    conflicts += index.resolve(&mut seen, |id, oid, _| {
        pending.remove(&oid);
        machine.contacts.insert(oid, id);
    });
    for (&oid, props) in &mut db.records {
        if pending.contains(&oid) {
            continue;
        }
        let name = read(props, GIVEN_NAME);
        let number = read(props, MOBILE_NUMBER);
        if name.is_empty() {
            conflicts += 1;
            continue;
        }
        let guest = (name.as_str(), number.as_str());
        let id = if let Some(k) = machine.contacts.get(&oid) {
            k.clone()
        } else {
            let card = format!(
                "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:pockethle-{}-{oid}\r\n\
                         FN:{name}\r\nTEL;TYPE=CELL:{number}\r\nEND:VCARD\r\n",
                machine.id
            );
            let id = key(&card)?;
            ensure!(records.len() < super::MAX_RECORDS, "ActSync library full");
            records.entry(id.clone()).or_insert(card);
            id
        };
        if !seen.insert(id.clone()) {
            conflicts += 1;
            continue;
        }
        let Some(card) = records.get_mut(&id) else {
            conflicts += 1;
            continue;
        };
        match change(machine.baseline.get(&id), card_digest(card), digest(guest)) {
            Change::Pull => *card = update(card, &name, &number),
            Change::Push => {
                write(props, card);
                dirty = true;
            }
            Change::Equal => {}
            Change::Conflict => {
                conflicts += 1;
                continue;
            }
        }
        machine.contacts.insert(oid, id.clone());
        machine.baseline.insert(id, card_digest(card));
    }
    for (id, card) in records.iter().filter(|(k, _)| k.ends_with(".vcf")) {
        if seen.contains(id) {
            continue;
        }
        if machine.baseline.contains_key(id) {
            conflicts += 1;
            continue;
        }
        ensure!(db.records.len() < 5000, "Contact store full");
        let oid = db.alloc_oid().context("Contact ID unavailable")?;
        if db.sort == 0 {
            db.sort = SORT_NAME;
        }
        write(db.records.entry(oid).or_default(), card);
        machine.contacts.insert(oid, id.clone());
        machine.baseline.insert(id.clone(), card_digest(card));
        dirty = true;
    }
    Ok((dirty, conflicts))
}
