//! CE recurrence stream. Dates are minutes since 1601, times are offsets
//! from midnight. Modified instances have their own payload and are never
//! silently flattened into the master.
use super::*;
const DAYS: [&str; 7] = ["SU", "MO", "TU", "WE", "TH", "FR", "SA"];
const DAY: u32 = 1440;
const NEVER: u32 = 0x5ae980df;
const MINUTE: u64 = 60 * TICKS;

fn stamp(t: u64) -> Result<u32> {
    ensure!(t.is_multiple_of(MINUTE), "Sub-minute recurrence");
    Ok((t / MINUTE).try_into()?)
}
fn as_date(min: u32) -> Result<Date> {
    Ok(OffsetDateTime::from_unix_timestamp(i64::from(min) * 60 - EPOCH)?.date())
}
fn monthly(start: Date, months: u32) -> Result<u32> {
    let month = start.month() as u32 - 1 + months;
    let d = Date::from_calendar_date(
        start.year() + i32::try_from(month / 12)?,
        Month::try_from((month % 12 + 1) as u8)?,
        start.day(),
    )?;
    stamp(((d.midnight().assume_utc().unix_timestamp() + EPOCH) as u64) * TICKS)
}
pub(super) fn encode(s: &str, rule: &str, start: u64, span: u32) -> Result<Value> {
    let first = stamp(start)?;
    let day = first / DAY * DAY;
    let time = first % DAY;
    let date = as_date(day)?;
    let mut args = BTreeMap::new();
    for pair in rule.split(';') {
        let (k, v) = pair.split_once('=').context("Malformed RRULE")?;
        ensure!(
            args.insert(k, v).is_none(),
            "Duplicate recurrence parameter"
        );
    }
    let freq = args.remove("FREQ").context("Missing frequency")?;
    let step = args.remove("INTERVAL").unwrap_or("1").parse::<u32>()?;
    ensure!((1..=999).contains(&step), "Invalid interval");
    let weekday = date.weekday().number_days_from_sunday() as u32;
    let mut mask = 1u32 << weekday;
    let (code, kind, interval, offset) = match freq {
        "DAILY" => (0x200a, 0, step * DAY, 0),
        "WEEKLY" => {
            if let Some(days) = args.remove("BYDAY") {
                mask = 0;
                for d in days.split(',') {
                    mask |= 1
                        << DAYS
                            .iter()
                            .position(|&n| n == d)
                            .context("Invalid weekday")?;
                }
            }
            ensure!(mask & (1 << weekday) != 0, "Start is not an occurrence");
            ensure!(
                args.remove("WKST").unwrap_or("SU") == "SU" || step == 1,
                "Unsupported week boundary"
            );
            (0x200b, 1, step, (step * 7 - 1) * DAY)
        }
        "MONTHLY" | "YEARLY" => {
            if let Some(n) = args.remove("BYMONTHDAY") {
                ensure!(n.parse::<u8>()? == date.day(), "Mismatched month day");
            }
            if let Some(n) = args.remove("BYMONTH") {
                ensure!(
                    freq == "YEARLY" && n.parse::<u8>()? == date.month() as u8,
                    "Mismatched month"
                );
            }
            let period = if freq == "YEARLY" { step * 12 } else { step };
            let phase = ((date.year() - 1601) as u32 * 12 + date.month() as u32 - 1) % period;
            (
                if freq == "YEARLY" { 0x200d } else { 0x200c },
                2,
                period,
                monthly(as_date(0)?, phase)?,
            )
        }
        _ => anyhow::bail!("Unsupported frequency"),
    };
    let (end_type, count, end) = if let Some(c) = args.remove("COUNT") {
        let n = c.parse::<u32>()?;
        ensure!((1..=10000).contains(&n), "Invalid recurrence count");
        let end = match kind {
            0 => day
                .checked_add((n - 1).checked_mul(interval).context("Series overflow")?)
                .context("Series overflow")?,
            1 => {
                let index = n - 1 + (mask & ((1 << weekday) - 1)).count_ones();
                let weeks = index / mask.count_ones();
                let last = (0..7)
                    .filter(|i| mask & (1 << i) != 0)
                    .nth((index % mask.count_ones()) as usize)
                    .context("Missing day")?;
                day.checked_add(
                    (weeks * 7 * step + last - weekday)
                        .checked_mul(DAY)
                        .context("Series overflow")?,
                )
                .context("Series overflow")?
            }
            _ => monthly(date, interval * (n - 1))?,
        };
        (0x2022, n, end)
    } else if let Some(until) = args.remove("UNTIL") {
        let end = u32::try_from(date_value(until)? / MINUTE)?;
        ensure!(end >= day, "Invalid end date");
        (0x2021, 0, end / DAY * DAY)
    } else {
        (0x2023, 0, NEVER)
    };
    ensure!(args.is_empty(), "Unsupported recurrence modifiers");
    let mut words = vec![kind, offset, interval, 0];
    match kind {
        1 => words.push(mask),
        2 => words.push(date.day().into()),
        _ => {}
    }
    let mut exceptions = BTreeSet::new();
    for line in s.lines() {
        let Some((tag, values)) = line.split_once(':') else {
            continue;
        };
        if tag.split(';').next() == Some("EXDATE") {
            for v in values.split(',') {
                let d = stamp(date_value(v)?)?;
                ensure!(
                    d >= day && d / DAY * DAY <= end && exceptions.len() < 512,
                    "Invalid exception"
                );
                exceptions.insert(d / DAY * DAY);
            }
        }
    }
    words.extend([end_type, count, 0, exceptions.len() as u32]);
    words.extend(exceptions);
    words.extend([
        0,
        day,
        end,
        0x3005,
        0x3005,
        time,
        time.checked_add(span).context("Duration overflow")?,
    ]);
    let mut blob = vec![4, 48, 4, 48];
    blob.extend(u16::to_le_bytes(code));
    blob.extend(words.into_iter().flat_map(u32::to_le_bytes));
    blob.extend([0, 0]);
    Ok(Value::Blob(blob))
}
fn date_value(v: &str) -> Result<u64> {
    Ok(date(v)?.0)
}
pub(super) fn decode(blob: &[u8], all_day: bool) -> Result<Vec<String>> {
    ensure!(
        blob.starts_with(&[4, 48, 4, 48]) && blob.len() >= 64,
        "Unknown recurrence"
    );
    let mut words = blob[6..].chunks_exact(4);
    let mut read = || -> Result<u32> {
        Ok(u32::from_le_bytes(
            words.next().context("Truncated series")?.try_into()?,
        ))
    };
    let kind = read()?;
    let _phase = read()?;
    let mut step = read()?;
    ensure!(read()? == 0, "Regenerating series");
    let mut rule = match kind {
        0 => {
            ensure!(step.is_multiple_of(DAY), "Sub-day frequency");
            step /= DAY;
            "DAILY".into()
        }
        1 => {
            let mask = read()?;
            ensure!((1..128).contains(&mask), "Invalid weekdays");
            format!(
                "WEEKLY;BYDAY={}",
                DAYS.iter()
                    .enumerate()
                    .filter_map(|(i, &d)| (mask & (1 << i) != 0).then_some(d))
                    .collect::<Vec<_>>()
                    .join(",")
            )
        }
        2 => {
            let d = read()?;
            let freq = if blob[4] == 13 && step.is_multiple_of(12) {
                step /= 12;
                "YEARLY"
            } else {
                "MONTHLY"
            };
            format!("{freq};BYMONTHDAY={d}")
        }
        _ => anyhow::bail!("Unknown pattern"),
    };
    if step != 1 {
        rule.push_str(&format!(";INTERVAL={step}"));
    }
    let ending = read()?;
    let count = read()?;
    ensure!(read()? == 0, "Unknown week boundary");
    let n = read()?;
    ensure!(n <= 512, "Too many exceptions");
    let exceptions = (0..n).map(|_| read()).collect::<Result<Vec<_>>>()?;
    ensure!(read()? == 0, "Modified instance");
    let _start = read()?;
    let end = read()?;
    ensure!(read()? == 0x3005 && read()? == 0x3005, "Unknown version");
    let offset = read()?;
    let _span = read()?;
    ensure!(
        offset < DAY
            && blob[blob.len() - words.remainder().len() - words.len() * 4..]
                .iter()
                .all(|&b| b == 0),
        "Unsupported extension"
    );
    let when =
        |tag: &str, t: u32| render(tag, (u64::from(t) + u64::from(offset)) * MINUTE, all_day);
    match ending {
        0x2022 => rule.push_str(&format!(";COUNT={count}")),
        0x2021 => rule.push_str(&format!(
            ";UNTIL={}",
            when("UNTIL", end)?.split_once(':').context("End")?.1
        )),
        0x2023 => {}
        _ => anyhow::bail!("Unknown recurrence end"),
    }
    let mut out = vec![format!("RRULE:FREQ={rule}")];
    for t in exceptions {
        out.push(when("EXDATE", t)?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn roundtrip_pattern_and_deleted_occurrence() -> Result<()> {
        for rule in [
            "FREQ=DAILY;COUNT=4",
            "FREQ=WEEKLY;BYDAY=MO,WE;COUNT=7",
            "FREQ=MONTHLY;UNTIL=20270920T130000Z",
            "FREQ=YEARLY",
        ] {
            let s=format!("DTSTART:20261221T130000Z\r\nDTEND:20261221T140000Z\r\nRRULE:{rule}\r\nEXDATE:20261221T130000Z");
            let row = calendar::encode(Event, &s)?;
            let raw = calendar::decode(Event, &row, "test", None)?;
            assert!(raw.contains("EXDATE:20261221T130000Z"));
            assert_eq!(calendar::encode(Event, &raw)?, row);
        }
        Ok(())
    }
    #[test]
    fn invalid_or_truncated_series_is_rejected() {
        for n in 0..96 {
            assert!(decode(&vec![4; n], false).is_err());
        }
        for rule in [
            "FREQ=DAILY;COUNT=0",
            "FREQ=DAILY;INTERVAL=0",
            "FREQ=DAILY;COUNT=999999",
            "FREQ=WEEKLY;BYDAY=XX",
        ] {
            assert!(encode("", rule, 0, 60).is_err());
        }
    }
}
