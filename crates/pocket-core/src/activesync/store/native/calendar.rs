//! calstore.dll uses FILETIME for start/due and signed minutes for duration.
//! An all-day event encodes one minute plus the number of extra whole days.
use super::*;
use time::{Date, Month, OffsetDateTime};

mod series;
fn recurrence_keys(kind: Kind) -> (u32, u32) {
    if kind == Task {
        (0x41160041, 0x41260002)
    } else {
        (0x40150041, OCCURRENCE)
    }
}
const START: u32 = 0x420d0040;
const DURATION: u32 = 0x42130003;
const STYLE: u32 = 0x42150003;
const OCCURRENCE: u32 = 0x42230002;
const LOCATION: u32 = 0x4208001f;
const SUBJECT: u32 = 0x0037001f;
const TASK_START: u32 = 0x41040040;
const DUE: u32 = 0x41050040;
const DONE: u32 = 0x410f0002;
const COMPLETED: u32 = 0x410f0040;
const EPOCH: i64 = 11_644_473_600;
const TICKS: u64 = 10_000_000;
pub(super) fn insert(v: &mut Volume, k: Kind, p: Properties) -> Result<(u32, u32)> {
    // The calendar store opens both databases even when reading just one.
    let events = database(v, name(Event), 0, &[START, OCCURRENCE, DURATION])?;
    let tasks = database(v, name(Task), 0, &[TASK_START, DUE, DONE])?;
    let db = if k == Task { tasks } else { events };
    let oid = alloc(v)?;
    let table = v.databases.get_mut(&db).context("Calendar unavailable")?;
    table.records.insert(oid, p);
    table.modified = modified_now();
    Ok((db, oid))
}

fn date(s: &str) -> Result<(u64, bool)> {
    let day = s.len() == 8;
    ensure!(
        s.is_ascii()
            && (day
                || (s.len() == 15 || (s.len() == 16 && s.ends_with('Z')))
                    && s.as_bytes()[8] == b'T'),
        "Invalid iCalendar date"
    );
    let d = Date::from_calendar_date(
        s[..4].parse()?,
        Month::try_from(s[4..6].parse::<u8>()?)?,
        s[6..8].parse()?,
    )?;
    let dt = if day {
        d.midnight()
    } else {
        d.with_hms(s[9..11].parse()?, s[11..13].parse()?, s[13..15].parse()?)?
    };
    let secs = dt.assume_utc().unix_timestamp() + EPOCH;
    ensure!(secs >= 0, "Date before CE epoch");
    Ok((secs as u64 * TICKS, day))
}
fn render(tag: &str, t: u64, day: bool) -> Result<String> {
    let d = OffsetDateTime::from_unix_timestamp((t / TICKS) as i64 - EPOCH)?;
    let ymd = format!("{:04}{:02}{:02}", d.year(), d.month() as u8, d.day());
    Ok(if day {
        format!("{tag};VALUE=DATE:{ymd}")
    } else {
        format!(
            "{tag}:{ymd}T{:02}{:02}{:02}Z",
            d.hour(),
            d.minute(),
            d.second()
        )
    })
}
fn escape(v: &str) -> String {
    v.replace('\\', "\\\\")
        .replace(';', "\\;")
        .replace(',', "\\,")
        .replace('\r', "")
        .replace('\n', "\\n")
}
fn unescape(s: &str) -> String {
    let mut chars = s.chars();
    let mut out = String::new();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n' | 'N') => out.push('\n'),
                Some(c) => out.push(c),
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}
pub(super) fn encode(k: Kind, s: &str) -> Result<Properties> {
    ensure!(
        !s.lines().any(|l| {
            let tag = l.split(':').next().unwrap_or_default().to_ascii_uppercase();
            tag.contains(";TZID=")
                || matches!(
                    tag.split(';').next(),
                    Some("RDATE" | "RECURRENCE-ID" | "DURATION")
                )
        }),
        "Unsupported calendar rule"
    );
    let mut p = Properties::new();
    for (tag, id) in [("SUMMARY", SUBJECT), ("LOCATION", LOCATION)] {
        if k == Task && id == LOCATION {
            continue;
        }
        let val = unescape(field(s, tag).unwrap_or_default());
        ensure!(val.encode_utf16().count() <= 2048, "Calendar text too long");
        p.insert(id, text(&val));
    }
    let start = field(s, "DTSTART").map(date).transpose()?;
    if k == Event {
        let (start, day) = start.context("Missing DTSTART")?;
        let (end, whole) = field(s, "DTEND")
            .map(date)
            .transpose()?
            .unwrap_or((start + if day { 86400 * TICKS } else { 0 }, day));
        ensure!(
            day == whole && end >= start && (end - start) % (60 * TICKS) == 0,
            "Invalid appointment range"
        );
        let minutes = i32::try_from((end - start) / (60 * TICKS))?;
        ensure!(!day || minutes >= 1440, "Empty all-day event");
        p.insert(START, Value::FileTime(start));
        p.insert(
            DURATION,
            Value::I32(if day { minutes - 1439 } else { minutes }),
        );
        p.insert(STYLE, Value::I32(if day { 1 } else { 2 }));
        p.insert(OCCURRENCE, Value::I16(0));
    } else {
        if let Some((t, _)) = start {
            p.insert(TASK_START, Value::FileTime(t));
        }
        for (tag, id) in [("DUE", DUE), ("COMPLETED", COMPLETED)] {
            if let Some(value) = field(s, tag) {
                p.insert(id, Value::FileTime(date(value)?.0));
            }
        }
        let done = field(s, "STATUS") == Some("COMPLETED") || p.contains_key(&COMPLETED);
        p.insert(DONE, Value::I16(i16::from(done)));
    }
    if let Some(rule) = field(s, "RRULE") {
        ensure!(
            s.lines().filter(|l| field(l, "RRULE").is_some()).count() == 1,
            "Multiple RRULEs"
        );
        let (start, day) = start.context("A series needs DTSTART")?;
        let span = match p.get(&DURATION) {
            Some(Value::I32(n)) => u32::try_from(*n)? + if day { 1439 } else { 0 },
            _ => 0,
        };
        let (pattern, flag) = recurrence_keys(k);
        p.insert(pattern, series::encode(s, rule, start, span)?);
        p.insert(flag, Value::I16(1));
    } else {
        ensure!(field(s, "EXDATE").is_none(), "Orphan exception");
    }
    Ok(p)
}

pub(super) fn decode(k: Kind, p: &Properties, uid: &str, base: Option<&str>) -> Result<String> {
    let (pattern, flag) = recurrence_keys(k);
    ensure!(
        matches!(p.get(&pattern), Some(Value::Blob(_)))
            || (!p.contains_key(&pattern) && matches!(p.get(&flag), None | Some(Value::I16(0)))),
        "Recurring item"
    );
    let component = if k == Event { "VEVENT" } else { "VTODO" };
    let mut lines = vec![
        "BEGIN:VCALENDAR".into(),
        "VERSION:2.0".into(),
        format!("BEGIN:{component}"),
    ];
    if let Some(base) = base {
        for line in base.lines() {
            let tag = line
                .split([';', ':'])
                .next()
                .unwrap_or_default()
                .to_ascii_uppercase();
            if !matches!(
                tag.as_str(),
                "BEGIN" | "END" | "VERSION" | "RRULE" | "EXDATE" | "SUMMARY" | "DTSTART"
            ) && !(if k == Event {
                matches!(tag.as_str(), "LOCATION" | "DTEND")
            } else {
                matches!(tag.as_str(), "DUE" | "COMPLETED" | "STATUS")
            }) {
                lines.push(line.to_string());
            }
        }
    } else {
        lines.push(format!("UID:{uid}"));
    }
    lines.push(format!("SUMMARY:{}", escape(&string(p, SUBJECT)?)));
    if k == Event {
        let (Some(Value::FileTime(t)), Some(Value::I32(m))) = (p.get(&START), p.get(&DURATION))
        else {
            anyhow::bail!("Incomplete appointment")
        };
        let day = p.get(&STYLE) == Some(&Value::I32(1));
        let mins = u64::try_from(*m)? + if day { 1439 } else { 0 };
        let end = t
            .checked_add(mins * 60 * TICKS)
            .context("Invalid event end")?;
        lines.push(render("DTSTART", *t, day)?);
        lines.push(render("DTEND", end, day)?);
        lines.push(format!("LOCATION:{}", escape(&string(p, LOCATION)?)));
    } else {
        for (id, tag) in [
            (TASK_START, "DTSTART"),
            (DUE, "DUE"),
            (COMPLETED, "COMPLETED"),
        ] {
            if let Some(Value::FileTime(t)) = p.get(&id) {
                if *t != 0 && *t != u64::MAX {
                    lines.push(render(
                        tag,
                        *t,
                        id != COMPLETED && t % (86400 * TICKS) == 0,
                    )?);
                }
            }
        }
        if p.get(&DONE) == Some(&Value::I16(1)) {
            lines.push("STATUS:COMPLETED".into());
        }
    }
    if let Some(Value::Blob(blob)) = p.get(&pattern) {
        lines.extend(series::decode(
            blob,
            k == Task || p.get(&STYLE) == Some(&Value::I32(1)),
        )?);
    }
    lines.push(format!("END:{component}"));
    lines.push("END:VCALENDAR\r\n".into());
    Ok(lines.join("\r\n"))
}
