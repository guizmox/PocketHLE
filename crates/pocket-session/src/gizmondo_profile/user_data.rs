//! Import contact and SMS backup files into one stopped Gizmondo shell profile.
use anyhow::{bail, ensure, Result};
use pocket_core::kernel::cedb::{ContactStore, Properties};
use pocket_library::{gizmondo_profile::FLASH, GameEntry};
use std::collections::{BTreeMap, HashSet};
use std::io::Read;
use std::path::Path;

pub const MAX_IMPORT_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_CONTACTS: usize = 5000;
const MAX_SMS: usize = 100;
pub(super) const CONTACTS_FILE: &str = "cedb-contacts.json";

// WinCE contact property IDs with the CEVT_LPWSTR type in the low word.
const GIVEN_NAME: u32 = 0x3a06_001f;
const MOBILE_NUMBER: u32 = 0x3a1c_001f;
const SORT_NAME: u32 = 0x4013_001f;

#[derive(serde::Deserialize)]
struct Contact {
    name: String,
    number: String,
}

struct Sms {
    number: String,
    text: String,
    timestamp_ms: u64,
    sent: bool,
    read: bool,
}

pub fn import_file(game: &GameEntry, root: &Path, kind: &str, path: &Path) -> Result<usize> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(MAX_IMPORT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    import_bytes(game, root, kind, &bytes)
}

pub fn import_bytes(game: &GameEntry, root: &Path, kind: &str, bytes: &[u8]) -> Result<usize> {
    ensure!(bytes.len() <= MAX_IMPORT_BYTES, "Import file is too large");
    let saves = checked_save_dir(game, root)?;
    match kind {
        "contacts" => import_contacts(&saves, vcard_contacts(std::str::from_utf8(bytes)?)?),
        "device_contacts" => import_contacts(&saves, serde_json::from_slice(bytes)?),
        "sms" => import_sms(&saves, xml_sms(bytes)?),
        _ => bail!("Unknown GTShell import type"),
    }
}

fn checked_save_dir(game: &GameEntry, root: &Path) -> Result<std::path::PathBuf> {
    ensure!(game.is_gizmondo_shell(), "GTShell profile required");
    let saves = game.save_dir(root);
    ensure!(
        pocket_core::cab::plain_path_below(root, &saves, true),
        "Invalid GTShell save directory"
    );
    Ok(saves)
}

fn import_contacts(saves: &Path, contacts: Vec<Contact>) -> Result<usize> {
    let path = saves.join(CONTACTS_FILE);
    match path.symlink_metadata() {
        Ok(_) => ensure!(
            pocket_core::cab::plain_path_below(saves, &path, false),
            "Invalid GTShell contacts file"
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let candidates: Vec<Properties> = contacts
        .into_iter()
        .take(MAX_CONTACTS)
        .filter_map(|contact| {
            let name = contact.name.trim();
            let number = contact
                .number
                .trim()
                .strip_prefix("tel:")
                .unwrap_or(contact.number.trim());
            let number: String = number
                .chars()
                .filter(|ch| !matches!(ch, ' ' | '(' | ')' | '-' | '.'))
                .collect();
            if name.is_empty()
                || name.contains('\0')
                || number.is_empty()
                || number.len() > 30
                || !number
                    .strip_prefix('+')
                    .unwrap_or(&number)
                    .bytes()
                    .all(|byte| byte.is_ascii_digit())
                || number == "+"
            {
                return None;
            }
            let name: Vec<_> = name
                .chars()
                .take(80)
                .collect::<String>()
                .encode_utf16()
                .collect();
            Some(BTreeMap::from([
                (GIVEN_NAME, name.clone()),
                (SORT_NAME, name),
                (MOBILE_NUMBER, number.encode_utf16().collect()),
            ]))
        })
        .collect();
    let mut store = ContactStore::default();
    store.path = Some(path);
    let mut count = 0;
    let mut exhausted = false;
    store
        .update(|db| {
            let mut existing: HashSet<_> = db
                .records
                .values()
                .filter_map(|record| {
                    Some((
                        record.get(&SORT_NAME)?.clone(),
                        record.get(&MOBILE_NUMBER)?.clone(),
                    ))
                })
                .collect();
            for record in candidates {
                if existing.insert((record[&SORT_NAME].clone(), record[&MOBILE_NUMBER].clone())) {
                    let Some(next) = db.next_oid.max(1).checked_add(1) else {
                        exhausted = true;
                        return None;
                    };
                    db.next_oid = next;
                    db.records.insert(db.next_oid, record);
                    count += 1;
                }
            }
            if count == 0 {
                return None;
            }
            db.sort = SORT_NAME;
            Some(())
        })?
        .map_or_else(
            || {
                ensure!(!exhausted, "GTShell contact IDs are exhausted");
                Ok(0)
            },
            |()| Ok(count),
        )
}

fn vcard_contacts(file: &str) -> Result<Vec<Contact>> {
    let mut unfolded = Vec::<String>::new();
    for line in file.lines() {
        if let Some(continuation) = line.strip_prefix([' ', '\t']) {
            if let Some(previous) = unfolded.last_mut() {
                previous.push_str(continuation);
            }
        } else {
            unfolded.push(line.to_owned());
        }
    }
    let mut output = Vec::new();
    let mut name = None;
    let mut numbers = Vec::new();
    let mut cards = 0;
    for line in unfolded {
        if line.eq_ignore_ascii_case("BEGIN:VCARD") {
            name = None;
            numbers.clear();
        } else if line.eq_ignore_ascii_case("END:VCARD") {
            cards += 1;
            if let Some(name) = name.take() {
                output.extend(
                    numbers
                        .drain(..)
                        .take(MAX_CONTACTS - output.len())
                        .map(|number| Contact {
                            name: String::clone(&name),
                            number,
                        }),
                );
            }
            if output.len() >= MAX_CONTACTS {
                break;
            }
        } else if let Some((attribute, value)) = line.split_once(':') {
            let field = attribute.split(';').next().unwrap_or_default();
            let field = field.rsplit('.').next().unwrap_or_default();
            if field.eq_ignore_ascii_case("FN") {
                name = Some(
                    value
                        .replace("\\,", ",")
                        .replace("\\;", ";")
                        .replace("\\\\", "\\"),
                );
            } else if field.eq_ignore_ascii_case("TEL") {
                numbers.push(value.to_owned());
            }
        }
    }
    ensure!(cards != 0, "Expected a UTF-8 vCard file");
    Ok(output)
}

fn xml_sms(bytes: &[u8]) -> Result<Vec<Sms>> {
    use quick_xml::events::Event;
    let mut parser = quick_xml::Reader::from_reader(bytes);
    let mut messages = Vec::new();
    let mut found = false;
    loop {
        match parser.read_event()? {
            Event::Start(ref event) | Event::Empty(ref event)
                if event.name().as_ref() == b"smses" =>
            {
                found = true
            }
            Event::Start(ref event) | Event::Empty(ref event)
                if found && event.name().as_ref() == b"sms" =>
            {
                let mut number = None;
                let mut text = None;
                let mut timestamp_ms = None;
                let mut sent = None;
                let mut read = false;
                for attr in event.attributes() {
                    let attr = attr?;
                    // Preserve line breaks and tabs in exported message bodies.
                    let decoded = parser.decoder().decode(&attr.value)?;
                    let value = quick_xml::escape::unescape(&decoded)?;
                    match attr.key.as_ref() {
                        b"address" => number = Some(value.into_owned()),
                        b"body" => text = Some(value.into_owned()),
                        b"date" => timestamp_ms = value.parse().ok(),
                        b"type" if value == "1" || value == "2" => sent = Some(value == "2"),
                        b"read" => read = value == "1",
                        _ => {}
                    }
                }
                if let (Some(number), Some(text), Some(timestamp_ms), Some(sent)) =
                    (number, text, timestamp_ms, sent)
                {
                    messages.push(Sms {
                        number,
                        text,
                        timestamp_ms,
                        sent,
                        read,
                    });
                }
            }
            Event::DocType(_) => bail!("SMS backup XML must not contain a DTD"),
            Event::Eof => break,
            _ => {}
        }
    }
    ensure!(found, "Expected an SMS Backup & Restore XML export");
    Ok(messages)
}

fn import_sms(saves: &Path, mut messages: Vec<Sms>) -> Result<usize> {
    use pocket_core::kernel::vfs::Vfs;
    use sha2::{Digest, Sha256};

    let flash = saves.join(FLASH.data);
    ensure!(
        pocket_core::cab::plain_path_below(saves, &flash, true),
        "Invalid GTShell Flash Disk"
    );
    let mut vfs = Vfs::default();
    vfs.mount_filesystem(FLASH.guest, flash);
    let mailbox = r"\Flash Disk\MyMessages";
    messages.sort_by_key(|sms| std::cmp::Reverse(sms.timestamp_ms));
    let mut count = 0;
    for sms in messages.into_iter().take(MAX_SMS) {
        let Ok(timestamp) = time::OffsetDateTime::from_unix_timestamp(
            (sms.timestamp_ms / 1000).try_into().unwrap_or(i64::MAX),
        ) else {
            continue;
        };
        if !(1970..=9999).contains(&timestamp.year())
            || sms.number.is_empty()
            || sms.number.contains('\0')
            || sms.number.encode_utf16().count() > 80
            || sms.text.contains('\0')
            || sms.text.is_empty()
            || sms.text.encode_utf16().count() > 4096
        {
            continue;
        }
        let stamp = format!(
            "{:04}{:02}{:02}{:02}{:02}{:02}",
            timestamp.year(),
            u8::from(timestamp.month()),
            timestamp.day(),
            timestamp.hour(),
            timestamp.minute(),
            timestamp.second()
        );
        let mut digest = Sha256::new();
        digest.update(sms.timestamp_ms.to_le_bytes());
        digest.update([u8::from(sms.sent)]);
        digest.update(sms.number.as_bytes());
        digest.update([0]);
        digest.update(sms.text.as_bytes());
        let fingerprint = u64::from_le_bytes(digest.finalize()[..8].try_into().unwrap());
        let stem = format!("{stamp}{fingerprint:016x}");
        let folder = if sms.sent { "sent" } else { "inbox" };
        let dir = format!(r"{mailbox}\{folder}");
        for path in [mailbox, &dir] {
            match vfs.create_directory(path) {
                Ok(()) | Err(183) => {}
                Err(error) => {
                    bail!("Could not create GTShell mailbox directory (WinCE error {error})")
                }
            }
        }
        let path = format!(r"{dir}\{stem}.sms");
        let status = if sms.sent || sms.read {
            SmsStatus::Read
        } else {
            SmsStatus::Unread
        };
        let archive = sms_archive(&sms, &stem, timestamp, status);
        match vfs.write_file_atomic(&path, &archive, true) {
            Ok(()) => count += 1,
            Err(80 | 183) if sms.sent => {}
            Err(80 | 183) => {
                let legacy = sms_archive(&sms, &stem, timestamp, SmsStatus::Legacy);
                // Replace only the exact archive generated by the old importer.
                // GTShell may have changed the header since then.
                if vfs.read_file_bytes(&path, legacy.len()).as_deref() == Ok(legacy.as_slice()) {
                    vfs.write_file_atomic(&path, &archive, false)
                        .map_err(|error| {
                            anyhow::anyhow!(
                                "Could not update GTShell message (WinCE error {error})"
                            )
                        })?;
                    count += 1;
                }
            }
            Err(error) => bail!("Could not write GTShell message (WinCE error {error})"),
        }
    }
    Ok(count)
}

fn wide(archive: &mut Vec<u8>, value: impl IntoIterator<Item = u16>) {
    archive.extend(value.into_iter().chain(Some(0)).flat_map(u16::to_le_bytes));
}

fn words(archive: &mut Vec<u8>, values: &[u16]) {
    archive.extend(values.iter().flat_map(|value| value.to_le_bytes()));
}

#[repr(u16)]
enum SmsStatus {
    Legacy = 0,
    Unread = 1,
    Read = 2,
}

/// GTShell 1.2 mailbox archive, with a header size, the versioned message
/// record, and the separate text body. Strings are NUL-terminated UTF-16LE.
/// The header includes the subject preview and three address lists.
fn sms_archive(sms: &Sms, id: &str, timestamp: time::OffsetDateTime, status: SmsStatus) -> Vec<u8> {
    let mut data = vec![0; 2];
    data.extend_from_slice(&0x0196_6151u32.to_le_bytes());
    wide(
        &mut data,
        std::iter::once(b'S' as u16).chain(id.encode_utf16()),
    );
    words(
        &mut data,
        &[1, u16::from(sms.read || sms.sent), 1, status as u16],
    );
    data.extend_from_slice(&[0, 0, 1, 0]);
    wide(&mut data, sms.number.encode_utf16().filter(|_| !sms.sent));
    wide(&mut data, std::iter::empty());
    wide(&mut data, std::iter::empty());
    data.extend_from_slice(&[0; 4]);
    let date = [
        timestamp.second().into(),
        timestamp.minute().into(),
        timestamp.hour().into(),
        timestamp.day().into(),
        u8::from(timestamp.month()).into(),
        timestamp.year() as u16,
        0,
        0,
    ];
    words(&mut data, &date);
    words(&mut data, &date);
    data.extend_from_slice(&[0; 16]);
    wide(
        &mut data,
        sms.text.chars().take(80).collect::<String>().encode_utf16(),
    );
    wide(&mut data, sms.number.encode_utf16().filter(|_| !sms.sent));
    wide(&mut data, std::iter::empty());
    words(&mut data, &[u16::from(sms.sent)]);
    if sms.sent {
        wide(&mut data, sms.number.encode_utf16());
    }
    data.extend_from_slice(&[0; 24]); // CC, BCC and optional metadata.
    let header_size = data.len() as u16;
    data[..2].copy_from_slice(&header_size.to_le_bytes());
    words(&mut data, &[0]);
    wide(&mut data, sms.text.encode_utf16());
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_exports_preserve_names_and_decode_sms_escaping() {
        let vcard = "BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Alice\r\n Example\r\nTEL;TYPE=CELL:+33123456789\r\nEND:VCARD\r\n";
        let contacts = vcard_contacts(vcard).unwrap();
        assert_eq!(contacts.len(), 1);
        assert_eq!(contacts[0].name, "AliceExample");
        assert_eq!(contacts[0].number, "+33123456789");
        let file = br#"<smses><sms address="+33123456789" body="Exemple &amp; test" date="1796894401000" type="1" read="0"/><sms address="12345" body="Draft" date="1796894400000" type="3" read="1"/></smses>"#;
        let sms = xml_sms(file).unwrap();
        assert_eq!(sms.len(), 1);
        assert_eq!(sms[0].text, "Exemple & test");
        assert!(!sms[0].sent);
        assert!(!sms[0].read);
        let multiline = b"<smses><sms address='1' body='A\tB\nC&#10;D' date='1' type='1'/></smses>";
        assert_eq!(xml_sms(multiline).unwrap()[0].text, "A\tB\nC\nD");
        let id = "20261210130821";
        let epoch = time::OffsetDateTime::UNIX_EPOCH;
        let archive = sms_archive(&sms[0], id, epoch, SmsStatus::Unread);
        let status_offset = 6 + (id.len() + 2) * 2 + 6;
        assert_eq!(&archive[status_offset..status_offset + 2], &[1, 0]);
        let read = sms_archive(&sms[0], id, epoch, SmsStatus::Read);
        assert_eq!(&read[status_offset..status_offset + 2], &[2, 0]);
        let offset = u16::from_le_bytes([archive[0], archive[1]]) as usize;
        assert_eq!(&archive[2..6], &0x0196_6151u32.to_le_bytes());
        let mut encoded = vec![0, 0];
        wide(&mut encoded, sms[0].text.encode_utf16());
        assert_eq!(&archive[offset..], encoded);
    }
}
