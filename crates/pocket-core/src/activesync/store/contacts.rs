//! Merge only the fields supported by the guest contact store. Preserve other
//! vCard lines and guest properties when changing a phone number or name.
use super::{
    change, fingerprint, formats::field, key, Candidates, Change, Fingerprint, Machine, Pairing,
    Records,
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
fn decode(v: &str) -> Vec<u16> {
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
    out.encode_utf16().collect()
}
fn update(card: &str, name: &str, number: &str) -> String {
    let mut out = String::new();
    let mut phone = false;
    for line in card.lines() {
        let tag = line.split([';', ':']).next().unwrap_or_default();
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
    props.insert(GIVEN_NAME, decode(name));
    props.insert(SORT_NAME, decode(name));
    props.insert(MOBILE_NUMBER, decode(number));
}

pub(super) fn sync(
    path: &Path,
    machine: &mut Machine,
    records: &mut Records,
    deletions: bool,
) -> Result<(usize, usize)> {
    let mut store = ContactStore::default();
    store.path = Some(path.into());
    let mut outcome = Ok((0, 0));
    store.update(
        |db| match merge(db, machine, records, deletions && path.is_file()) {
            Ok((dirty, count)) => {
                outcome = Ok((count, db.records.len()));
                dirty.then_some(())
            }
            Err(err) => {
                outcome = Err(err);
                None
            }
        },
    )?;
    outcome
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
                (None, Some(card)) if base == Some(&digest(fields(card))) => {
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
            index.add(digest(fields(card)), id);
        }
    }

    let mut seen = std::collections::BTreeSet::new();
    for (&oid, props) in &mut db.records {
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
            match index.resolve(&digest(guest), &mut seen) {
                Pairing::Unique(id) => id,
                Pairing::Conflict => {
                    conflicts += 1;
                    continue;
                }
                Pairing::New => {
                    let card = format!(
                        "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:pockethle-{}-{oid}\r\n\
                         FN:{name}\r\nTEL;TYPE=CELL:{number}\r\nEND:VCARD\r\n",
                        machine.id
                    );
                    let id = key(&card)?;
                    ensure!(records.len() < super::MAX_RECORDS, "ActSync library full");
                    records.entry(id.clone()).or_insert(card);
                    id
                }
            }
        };
        if !seen.insert(id.clone()) {
            conflicts += 1;
            continue;
        }
        let Some(card) = records.get_mut(&id) else {
            conflicts += 1;
            continue;
        };
        let local = fields(card);
        match change(machine.baseline.get(&id), digest(local), digest(guest)) {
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
        machine.baseline.insert(id, digest(fields(card)));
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
        let oid = db
            .next_oid
            .max(1)
            .checked_add(1)
            .context("Contact ID overflow")?;
        ensure!(!db.records.contains_key(&oid), "Invalid contact counter");
        db.next_oid = oid;
        if db.sort == 0 {
            db.sort = SORT_NAME;
        }
        write(db.records.entry(oid).or_default(), card);
        machine.contacts.insert(oid, id.clone());
        machine.baseline.insert(id.clone(), digest(fields(card)));
        dirty = true;
    }
    Ok((dirty, conflicts))
}
