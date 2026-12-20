//! PMail attachment descriptors are UTF-16 key/value pairs. A1 is the
//! basename, S1 the status and X1 marks a downloaded file. Only access
//! files below the configured guest attachment directory.
use super::*;
use crate::activesync::store::formats::hex_digest;
use base64::{engine::general_purpose::STANDARD, Engine};
use mail_parser::{MessageParser, MimeHeaders};
pub(in crate::activesync::store::native) const PARTS: u32 = 0xd0041;
const ROOT: &str = r"\Windows\Attachments";
const MAX_PARTS: usize = 32;
const MAX: usize = super::super::super::LIMIT;
type Files = Vec<(String, Vec<u8>)>;

fn path(name: &str) -> Result<String> {
    ensure!(
        !name.is_empty()
            && name.len() <= 160
            && !name.starts_with('.')
            && !name.ends_with(['.', ' '])
            && !name
                .chars()
                .any(|c| c.is_control() || r#"\/:*?"<>|"#.contains(c)),
        "Unsafe attachment name"
    );
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();
    ensure!(
        !matches!(stem.as_str(), "CON" | "PRN" | "NUL" | "AUX")
            && !matches!(
                stem.as_bytes(),
                [b'C', b'O', b'M', b'1'..=b'9'] | [b'L', b'P', b'T', b'1'..=b'9']
            ),
        "Reserved name"
    );
    Ok(format!("{ROOT}\\{name}"))
}

pub(super) fn project(raw: &str) -> Result<(String, Files)> {
    ensure!(raw.len() <= MAX, "Large MIME input");
    let (header, _) = raw.split_once("\r\n\r\n").context("Missing headers")?;
    if field(header, "Content-Type").is_none()
        && field(header, "Content-Transfer-Encoding").is_none()
        && !header.contains("=?")
        && !header.lines().any(|l| l.starts_with([' ', '\t']))
    {
        return Ok((raw.into(), vec![]));
    }
    ensure!(header.len() <= 16384, "Large MIME input");
    let msg = MessageParser::default()
        .parse(raw.as_bytes())
        .context("Malformed MIME message")?;
    ensure!(
        msg.parts.len() <= 128
            && msg.attachment_count() <= MAX_PARTS
            && !msg.parts.iter().any(|p| p.is_encoding_problem),
        "Unsupported MIME structure"
    );
    if field(header, "Content-Type")
        .is_some_and(|t| t.to_ascii_lowercase().starts_with("multipart/"))
    {
        ensure!(
            matches!(msg.root_part().body,mail_parser::PartType::Multipart(ref ids) if !ids.is_empty()),
            "Missing MIME boundary"
        );
    }
    let mut files = vec![];
    let mut remaining = MAX;
    for (i, p) in msg.attachments().enumerate() {
        let name = p.attachment_name().unwrap_or("attachment.bin");
        path(name)?;
        let bytes = p.contents();
        remaining = remaining
            .checked_sub(bytes.len())
            .context("Attachments too large")?;
        let digest = hex_digest(bytes);
        let leaf = format!("{}-{}-{name}", &digest[..24], i + 1);
        path(&leaf)?;
        files.push((leaf, bytes.to_vec()));
    }
    let unfolded = header.replace("\r\n ", " ").replace("\r\n\t", " ");
    let mut lines = Vec::new();
    for line in unfolded.lines() {
        let (tag, _) = line.split_once(':').context("Bad mail header")?;
        let lower = tag.to_ascii_lowercase();
        if lower.starts_with("content-") || lower == "mime-version" {
            continue;
        }
        if lower == "subject" {
            lines.push(format!(
                "Subject: {}",
                msg.subject().unwrap_or_default().replace(['\r', '\n'], " ")
            ));
        } else {
            lines.push(line.to_string());
        }
    }
    Ok((
        format!(
            "{}\r\n\r\n{}",
            lines.join("\r\n"),
            msg.body_text(0).unwrap_or_default()
        ),
        files,
    ))
}

pub(super) fn describe(p: &mut Properties, files: &Files) {
    if files.is_empty() {
        return;
    }
    let mut data = String::new();
    for (i, (name, _)) in files.iter().enumerate() {
        let n = i + 1;
        data.push_str(&format!("A{n}\0{name}\0S{n}\x000\0X{n}\x001\0"));
    }
    data.push('\0');
    p.insert(
        PARTS,
        Value::Blob(data.encode_utf16().flat_map(u16::to_le_bytes).collect()),
    );
    p.insert(COUNTER, Value::U32(files.len() as u32));
}

pub(in crate::activesync::store::native) fn install(
    vfs: &mut Vfs,
    raw: &str,
    created: &mut Vec<String>,
) -> Result<()> {
    let (_, files) = project(raw)?;
    for (name, data) in files {
        let file = path(&name)?;
        match vfs.create_directory(ROOT) {
            Ok(()) | Err(183) => {}
            Err(e) => anyhow::bail!("Cannot open attachment directory ({e})"),
        }
        match vfs.read_file_bytes(&file, MAX) {
            Ok(bytes) => ensure!(bytes == data, "Attachment collision"),
            Err(2 | 3) => {
                vfs.write_file_atomic(&file, &data, true)
                    .map_err(|e| anyhow::anyhow!("Attachment write failed ({e})"))?;
                created.push(file);
            }
            Err(e) => anyhow::bail!("Cannot check attachment ({e})"),
        }
    }
    Ok(())
}

pub(super) fn restore(
    vfs: &mut Vfs,
    p: &Properties,
    plain: String,
    base: Option<&str>,
) -> Result<String> {
    let mut files = Files::new();
    ensure!(
        !matches!(p.get(&FOLDER),Some(Value::U32(f)) if f & 0x40000000!=0)
            || p.contains_key(&PARTS),
        "Missing attachment descriptors"
    );
    if let Some(parts) = p.get(&PARTS) {
        let Value::Blob(blob) = parts else {
            anyhow::bail!("Invalid attachment descriptor type");
        };
        ensure!(
            blob.len() <= 32768 && blob.len().is_multiple_of(2) && blob.ends_with(&[0, 0, 0, 0]),
            "Bad attachment table"
        );
        let s = String::from_utf16(
            &blob
                .chunks_exact(2)
                .map(|p| u16::from_le_bytes([p[0], p[1]]))
                .collect::<Vec<_>>(),
        )?;
        let mut fields = s.split_terminator('\0');
        let mut total = 0;
        while let Some(k) = fields.next() {
            if k.is_empty() {
                break;
            }
            let value = fields.next().context("Missing attachment name")?;
            if !k.starts_with('A') {
                continue;
            }
            ensure!(files.len() < MAX_PARTS, "Too many attachments");
            let data = vfs
                .read_file_bytes(&path(value)?, MAX - total)
                .map_err(|_| anyhow::anyhow!("Missing attachment"))?;
            total += data.len();
            files.push((value.to_string(), data));
        }
        ensure!(
            !files.is_empty() && p.get(&COUNTER) == Some(&Value::U32(files.len() as u32)),
            "Incomplete attachments"
        );
    }
    if let Some(raw) = base {
        if let Ok((text, original)) = project(raw) {
            if text == plain && original == files {
                return Ok(raw.into());
            }
        }
    }
    if files.is_empty() {
        return Ok(plain);
    }
    let (head, body) = plain.split_once("\r\n\r\n").context("Invalid message")?;
    let boundary = format!("ph-{}", hex_digest(plain.as_bytes()));
    let mut out = format!(
        "{head}\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"{boundary}\"\r\n\r\n\
         --{boundary}\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{body}\r\n"
    );
    for (i, (name, data)) in files.into_iter().enumerate() {
        let prefix = format!("{}-{}-", &hex_digest(&data)[..24], i + 1);
        let name = name.strip_prefix(&prefix).unwrap_or(&name);
        out.push_str(&format!("--{boundary}\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=\"{name}\"\r\nContent-Transfer-Encoding: base64\r\n\r\n"));
        for chunk in data.chunks(57) {
            STANDARD.encode_string(chunk, &mut out);
            out.push_str("\r\n");
        }
        ensure!(out.len() <= MAX, "Export too large");
    }
    out.push_str(&format!("--{boundary}--\r\n"));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    const RAW:&str=concat!("From: joe@example.com\r\nMessage-ID: <test>\r\nSubject: =?UTF-8?B?Q2Fmw6k=?=\r\n",
    "Content-Type: multipart/mixed; boundary=a\r\n\r\n--a\r\nContent-Type: multipart/alternative; boundary=b\r\n\r\n",
    "--b\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\nHi=21\r\n",
    "--b\r\nContent-Type: text/html\r\n\r\n<b>Hi!</b>\r\n--b--\r\n",
    "--a\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=demo.bin\r\nContent-Transfer-Encoding: base64\r\n\r\nAP8B\r\n--a--\r\n");
    #[test]
    fn malformed_descriptors_never_turn_into_plain_mail() {
        let mut row =
            Properties::from([(FOLDER, Value::U32(0x400000fe)), (COUNTER, Value::U32(1))]);
        for invalid in [Value::U32(0), Value::Blob(vec![]), Value::Blob(vec![0])] {
            row.insert(PARTS, invalid);
            assert!(restore(&mut Vfs::default(), &row, String::new(), None).is_err());
        }
    }

    #[test]
    fn mime_survives_native_import_and_export() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut vfs = Vfs::default();
        vfs.mount_filesystem(r"\Windows", dir.path());
        let (text, files) = project(RAW)?;
        assert!(text.contains("Café") && text.ends_with("Hi!"), "{text}");
        assert_eq!(files[0].1, [0, 255, 1]);
        let mut created = vec![];
        install(&mut vfs, RAW, &mut created)?;
        install(&mut vfs, RAW, &mut created)?;
        assert_eq!(created.len(), 1);
        let mut p = Properties::new();
        describe(&mut p, &files);
        assert_eq!(restore(&mut vfs, &p, text.clone(), Some(RAW))?, RAW);
        let changed = restore(&mut vfs, &p, text.replace("Hi!", "Changed"), Some(RAW))?;
        let (body, parts) = project(&changed)?;
        assert!(body.ends_with("Changed"), "{body}");
        assert_eq!(parts, files);
        assert!(project(&RAW.replace("demo.bin", "../evil")).is_err());
        Ok(())
    }
}
