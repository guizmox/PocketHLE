//! PMail stores message bodies separately from its folder and message index.
pub(super) mod mime;
use super::*;

pub(super) const MESSAGES: &str = r"\PMAILDB";
const INDEX: &str = r"\PMAILDB2";
const ID: u32 = 0x13;
const COUNTER: u32 = 0x000c0013;
const FOLDER: u32 = 0x00010013;
const HEADER: u32 = 0x00080041;
const BODY: u32 = 0x000a001f;
const INBOX: u16 = 254;

pub(super) fn inbox(row: &Properties) -> bool {
    matches!(row.get(&FOLDER),Some(Value::U32(f)) if f & 0xffff == u32::from(INBOX))
        && matches!(row.get(&ID),Some(Value::U32(n)) if *n!=0)
}
fn init(v: &mut Volume) -> Result<(u32, u32)> {
    match (find(v, MESSAGES), find(v, INDEX)) {
        (Some(m), Some(i)) => return Ok((m, i)),
        (None, None) => {}
        _ => anyhow::bail!("Incomplete PMail store"),
    }
    let m = database(v, MESSAGES, 0x123, &[0x5001f, 0x7001f, 0x40040, 0x30012])?;
    let i = database(v, INDEX, 0, &[0x12, 0x60012, 0x3001f, 0x40013])?;
    let header = alloc(v)?;
    let table = v.databases.get_mut(&m).context("Missing PMail")?;
    table.records.insert(
        header,
        Properties::from([
            (ID, Value::U32(0)),
            (0xb0012, Value::U16(512)),
            (COUNTER, Value::U32(0)),
        ]),
    );
    for (id, label, flags) in [
        (250, "ActiveSync", 0),
        (INBOX, "Inbox", 65),
        (253, "Outbox", 128),
        (252, "Sent", 256),
    ] {
        let oid = alloc(v)?;
        let mut row = Properties::from([
            (0x12, Value::U16(id)),
            (0x1001f, text(label)),
            (0x60012, Value::U16(if id == 250 { 65535 } else { 250 })),
        ]);
        if flags != 0 {
            row.insert(0x80013, Value::U32(flags));
        }
        v.databases
            .get_mut(&i)
            .context("Missing PMail index")?
            .records
            .insert(oid, row);
    }
    Ok((m, i))
}

pub(super) fn insert(v: &mut Volume, mut row: Properties) -> Result<(u32, u32)> {
    let (m, i) = init(v)?;
    ensure!(
        v.databases[&i]
            .records
            .values()
            .any(|r| r.get(&0x12) == Some(&Value::U16(INBOX))
                && r.get(&0x60012) == Some(&Value::U16(250))),
        "Missing device Inbox"
    );
    let index_oid = alloc(v)?;
    let oid = alloc(v)?;
    let db = v.databases.get_mut(&m).context("Missing PMail")?;
    let head = db
        .records
        .values_mut()
        .find(|r| r.get(&ID) == Some(&Value::U32(0)))
        .context("Missing PMail header")?;
    let Some(Value::U32(counter)) = head.get_mut(&COUNTER) else {
        anyhow::bail!("Invalid PMail counter")
    };
    let id = counter.checked_add(1).context("PMail ID limit")?;
    *counter = id;
    ensure!(
        !db.records
            .values()
            .any(|r| r.get(&ID) == Some(&Value::U32(id))),
        "Duplicate PMail ID"
    );
    let flag = if row.contains_key(&mime::PARTS) {
        0x40000000
    } else {
        0
    };
    row.extend([
        (ID, Value::U32(id)),
        (FOLDER, Value::U32(flag | u32::from(INBOX))),
        (0x20013, Value::U32(0)),
        (0x40040, Value::FileTime(modified_now())),
        (0xd001f, text("")),
    ]);
    db.records.insert(oid, row);
    db.modified = modified_now();
    let index = v.databases.get_mut(&i).context("Missing PMail index")?;
    index.records.insert(
        index_oid,
        Properties::from([
            (0x2001f, text("")),
            (0x3001f, text("")),
            (0x40013, Value::U32(id)),
            (0x50013, Value::U32(oid)),
        ]),
    );
    index.modified = modified_now();
    Ok((m, oid))
}

pub(super) fn encode(raw: &str) -> Result<Properties> {
    let (raw, files) = mime::project(raw)?;
    let (head, body) = raw.split_once("\r\n\r\n").context("Missing mail headers")?;
    ensure!(
        !raw.contains('\0')
            && (field(head, "From").is_some() || field(head, "Message-ID").is_some())
            && !head.lines().any(|line| line.starts_with([' ', '\t']))
            && field(head, "Content-Type").is_none_or(|s| s
                .split(';')
                .next()
                .is_some_and(|v| v.trim().eq_ignore_ascii_case("text/plain")))
            && field(head, "Content-Transfer-Encoding")
                .is_none_or(|s| matches!(s.to_ascii_lowercase().as_str(), "7bit" | "8bit")),
        "Only inline text supported"
    );
    let len = body.encode_utf16().count();
    ensure!(
        head.encode_utf16().count() <= 4096 && len <= 30000,
        "Mail exceeds inline storage"
    );
    let blob = format!("{head}\r\n\r\n\0\0")
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let mut p = Properties::from([
        (HEADER, Value::Blob(blob)),
        (BODY, text(body)),
        (0x30012, Value::U16(len as u16)),
        (0x90013, Value::U32(len as u32)),
        (
            0x110013,
            Value::U32((len + files.iter().map(|(_, data)| data.len()).sum::<usize>()).try_into()?),
        ),
    ]);
    for (id, tag) in [(0x5001f, "From"), (0x6001f, "To"), (0x7001f, "Subject")] {
        p.insert(id, text(field(head, tag).unwrap_or_default()));
    }
    mime::describe(&mut p, &files);
    Ok(p)
}

pub(super) fn decode(
    vfs: &mut Vfs,
    p: &Properties,
    uid: &str,
    base: Option<&str>,
) -> Result<String> {
    ensure!(
        inbox(p) && p.contains_key(&BODY),
        "Not an inline inbox message"
    );
    let Some(Value::Blob(blob)) = p.get(&HEADER) else {
        anyhow::bail!("Missing header")
    };
    // Bound the UTF-16 allocation before decoding untrusted CE properties.
    ensure!(
        blob.len() <= (4096 + 6) * 2 && blob.len().is_multiple_of(2),
        "Invalid Unicode mail"
    );
    let units: Vec<_> = blob
        .chunks_exact(2)
        .map(|a| u16::from_le_bytes([a[0], a[1]]))
        .take_while(|c| *c != 0)
        .collect();
    let headers = String::from_utf16(&units)?;
    let mut head = headers.trim_end_matches(['\r', '\n']).to_string();
    ensure!(!head.contains("\r\n\r\n"), "Invalid header boundary");
    if head.is_empty() {
        head = format!("Message-ID: <{uid}@pockethle.local>");
        for (id, tag) in [(0x5001f, "From"), (0x6001f, "To"), (0x7001f, "Subject")] {
            head.push_str(&format!(
                "\r\n{tag}: {}",
                string(p, id)?.replace(['\r', '\n'], " ")
            ));
        }
    }
    mime::restore(vfs, p, format!("{head}\r\n\r\n{}", string(p, BODY)?), base)
}

pub(super) fn remove_index(v: &mut Volume, oid: u32) -> Result<()> {
    let i = find(v, INDEX).context("Missing mail index")?;
    let db = v.databases.get_mut(&i).context("Missing PMail index")?;
    let n = db.records.len();
    db.records
        .retain(|_, r| r.get(&0x50013) != Some(&Value::U32(oid)));
    ensure!(db.records.len() + 1 == n, "Ambiguous mail index");
    db.modified = modified_now();
    Ok(())
}
