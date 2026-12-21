use super::{Records, LIMIT};
use anyhow::{bail, ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::{io::Write, path::Path};

pub(super) fn extension(p: &Path) -> String {
    p.extension()
        .and_then(|x| x.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}
pub(super) fn field<'a>(s: &'a str, name: &str) -> Option<&'a str> {
    s.lines().find_map(|line| {
        let (tag, value) = line.split_once(':')?;
        (tag.split(';').next()?.eq_ignore_ascii_case(name)).then(|| value.trim())
    })
}
pub(super) fn key(data: &str) -> Result<String> {
    let (kind, ext, uid) = if data.starts_with("BEGIN:VCARD\r\n") {
        ("contact", "vcf", field(data, "UID"))
    } else if data.starts_with("BEGIN:VCALENDAR\r\n") {
        (
            if data.lines().any(|l| l == "BEGIN:VTODO") {
                "task"
            } else {
                "event"
            },
            "ics",
            field(data, "UID"),
        )
    } else {
        (
            "mail",
            "eml",
            field(
                data.split_once("\r\n\r\n")
                    .context("Missing mail headers")?
                    .0,
                "Message-ID",
            ),
        )
    };
    // A card without a UID has a reproducible identity until its first edit.
    // The guest-to-host update writes that identity into the exported card.
    if kind == "contact" && uid.is_none_or(str::is_empty) {
        return Ok(format!(
            "contact-{}.vcf",
            hex_digest(contact_uid(data).as_bytes())
        ));
    }
    let id = uid.filter(|v| !v.is_empty()).unwrap_or(data);
    Ok(format!("{kind}-{}.{ext}", hex_digest(id.as_bytes())))
}
pub(super) fn contact_uid(card: &str) -> String {
    format!("pockethle-vcard-{}", hex_digest(card.as_bytes()))
}

pub(super) fn hex_digest(bytes: &[u8]) -> String {
    let mut hash = String::with_capacity(64);
    use std::fmt::Write;
    for byte in Sha256::digest(bytes) {
        write!(hash, "{byte:02x}").expect("writing to a String");
    }
    hash
}

pub(super) fn parse(path: &Path, input: &str) -> Result<Records> {
    parse_format(&extension(path), input)
}

pub(super) fn parse_format(ext: &str, input: &str) -> Result<Records> {
    ensure!(
        input.len() <= LIMIT && !input.contains('\0'),
        "Expected UTF-8 data up to 8 MiB"
    );
    let text = input.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    ensure!(!text.contains('\r'), "Invalid line ending");
    let mut records = Records::new();
    let mut add = |item: String| -> Result<()> {
        ensure!(
            item.len() <= LIMIT && records.len() < 5000,
            "Import limit exceeded"
        );
        let id = key(&item)?;
        ensure!(
            id.ends_with(&format!(".{ext}")) && records.insert(id, item).is_none(),
            "Duplicate or invalid item"
        );
        Ok(())
    };
    if ext == "eml" {
        let headers = text
            .split_once("\n\n")
            .context("Missing email body separator")?
            .0;
        ensure!(
            field(headers, "From").is_some() || field(headers, "Message-ID").is_some(),
            "Missing email sender or ID"
        );
        add(text.replace('\n', "\r\n"))?;
    } else {
        let calendar = ext == "ics";
        ensure!(calendar || ext == "vcf", "Use .vcf, .ics or .eml");
        let mut item = String::new();
        let mut end = "";
        let mut inside = false;
        for line in text.replace("\n ", "").replace("\n\t", "").lines() {
            if end.is_empty() {
                match line {
                    "BEGIN:VCALENDAR" if calendar && !inside => inside = true,
                    "END:VCALENDAR" if inside => inside = false,
                    "BEGIN:VEVENT" if inside => end = "END:VEVENT",
                    "BEGIN:VTODO" if inside => end = "END:VTODO",
                    "BEGIN:VCARD" if !calendar => end = "END:VCARD",
                    "" => continue,
                    _ if inside && !line.starts_with("BEGIN:") && !line.starts_with("END:") => {
                        continue
                    }
                    _ => bail!("Unsupported component or malformed file"),
                }
                if end.is_empty() {
                    continue;
                }
                if calendar {
                    item.push_str("BEGIN:VCALENDAR\r\nVERSION:2.0\r\n");
                }
            } else if line != end {
                ensure!(
                    !line.starts_with("BEGIN:") && !line.starts_with("END:"),
                    "Unsupported nested component"
                );
            }
            item.push_str(line);
            item.push_str("\r\n");
            if line == end {
                if calendar {
                    item.push_str("END:VCALENDAR\r\n");
                } else {
                    ensure!(
                        field(&item, "FN").is_some_and(|v| !v.is_empty()),
                        "Missing contact name"
                    );
                }
                add(std::mem::take(&mut item))?;
                end = "";
            }
        }
        ensure!(
            !inside && end.is_empty() && !records.is_empty(),
            "Empty or incomplete file"
        );
    }
    Ok(records)
}

/// Write the locked profile and portable copies from the same in-memory revision.
/// Never use guest strings as paths or walk the host's exchange directory.
pub(super) fn archive(path: &Path, db: &super::Library) -> Result<String> {
    use zip::{write::SimpleFileOptions, ZipWriter};
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().context("Select a local file")?)?;
    let mut zip = ZipWriter::new(tmp.as_file_mut());
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    zip.start_file(super::DATABASE, options)?;
    pocket_snapshot::write_value(&mut zip, db)?;
    for (index, (id, item)) in db.records.iter().enumerate() {
        let (folder, ext) = match id.split_once('-').map(|(kind, _)| kind) {
            Some("contact") => ("Contacts", "vcf"),
            Some("event") => ("Calendar", "ics"),
            Some("task") => ("Tasks", "ics"),
            Some("mail") => ("Inbox", "eml"),
            _ => bail!("Unknown ActSync record type"),
        };
        zip.start_file(format!("{folder}/{index:05}.{ext}"), options)?;
        zip.write_all(item.as_bytes())?;
    }
    zip.finish()?.sync_all()?;
    pocket_host_fs::persist_new(tmp, path).context("Publishing ActSync export")?;
    Ok(format!(
        "Exported {} items and library database",
        db.records.len()
    ))
}

pub(super) fn export(path: &Path, records: &Records) -> Result<String> {
    let ext = extension(path);
    let dir = path.parent().context("Select a local file")?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    let mut count = 0;
    if ext == "ics" {
        write!(tmp, "BEGIN:VCALENDAR\r\nVERSION:2.0\r\n")?;
    }
    for (id, item) in records {
        if extension(Path::new(id)) != ext {
            continue;
        }
        count += 1;
        if ext == "ics" {
            let component = item
                .strip_prefix("BEGIN:VCALENDAR\r\nVERSION:2.0\r\n")
                .and_then(|v| v.strip_suffix("END:VCALENDAR\r\n"))
                .context("Invalid event")?;
            tmp.write_all(component.as_bytes())?;
        } else {
            ensure!(
                ext != "eml" || count == 1,
                "Use a new folder name ending in .mail for multiple messages"
            );
            tmp.write_all(item.as_bytes())?;
        }
    }
    if ext == "mail" {
        let folder = tempfile::tempdir_in(dir)?;
        for (_, item) in records.iter().filter(|(k, _)| k.ends_with(".eml")) {
            std::fs::write(folder.path().join(format!("message-{count:05}.eml")), item)?;
            count += 1;
        }
        ensure!(
            count > 0 && !path.try_exists()?,
            "No mail or destination exists"
        );
        std::fs::rename(folder.path(), path)?;
    } else {
        ensure!(count > 0, "No matching records");
        if ext == "ics" {
            write!(tmp, "END:VCALENDAR\r\n")?;
        }
        tmp.as_file().sync_all()?;
        pocket_host_fs::persist_new(tmp, path).context("Publishing ActSync export")?;
    }
    Ok(format!("Exported {count} items"))
}
