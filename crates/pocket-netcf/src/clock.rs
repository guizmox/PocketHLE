//! Managed wall clock. Like the existing VB clock, the guest uses UTC.
use crate::{
    metadata::framework::ClockMember,
    vm::{Fault, Machine, Value},
};
use std::time::{SystemTime, UNIX_EPOCH};

const SECOND: i64 = 10_000_000;
const MILLISECOND: i64 = SECOND / 1000;
const DAY: i64 = 86_400 * SECOND;
const UNIX_TICKS: i64 = 719_162 * DAY;
pub(crate) const MAX_TICKS: i64 = 3_652_059 * DAY - 1;

fn ticks(value: Value) -> Result<i64, Fault> {
    match value {
        Value::DateTimeTicks(n) if (0..=MAX_TICKS).contains(&n) => Ok(n),
        // Legacy VM dates store whole seconds since 1970.
        Value::DateTime(n) => i64::try_from(n)
            .ok()
            .and_then(|n| n.checked_mul(SECOND))
            .and_then(|t| t.checked_add(UNIX_TICKS))
            .filter(|&t| t <= MAX_TICKS)
            .ok_or(Fault::TimeOverflow),
        _ => Err(Fault::InvalidSignature),
    }
}

pub(crate) fn unix_seconds(value: Value) -> Option<u64> {
    u64::try_from((ticks(value).ok()? - UNIX_TICKS).div_euclid(SECOND)).ok()
}

fn date_at(time: SystemTime) -> Result<Value, Fault> {
    let delta = match time.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_nanos() as i128,
        Err(e) => -(e.duration().as_nanos() as i128),
    };
    let n = i128::from(UNIX_TICKS) + delta.div_euclid(100);
    if !(0..=i128::from(MAX_TICKS)).contains(&n) {
        return Err(Fault::TimeOverflow);
    }
    Ok(Value::DateTimeTicks(n as i64))
}

pub(crate) fn construct(member: ClockMember, args: &[Value]) -> Result<Value, Fault> {
    use Value::{Int, Long, TimeSpan};
    match (member, args) {
        (ClockMember::FromTicks, [Long(n)]) => Ok(TimeSpan(*n)),
        (ClockMember::FromComponents, [Int(h), Int(m), Int(s)]) => {
            let seconds = i64::from(*h) * 3600 + i64::from(*m) * 60 + i64::from(*s);
            seconds
                .checked_mul(SECOND)
                .map(TimeSpan)
                .ok_or(Fault::ArgumentOutOfRange)
        }
        _ => Err(Fault::InvalidSignature),
    }
}

/// A session's wall clock and uptime can be held independently in rendering tests.
#[derive(Default)]
pub(crate) struct Clock {
    #[cfg(test)]
    pub(crate) fixed: Option<(SystemTime, i32)>,
}

impl Clock {
    pub(crate) fn now(&self) -> SystemTime {
        #[cfg(test)]
        if let Some((now, _)) = self.fixed {
            return now;
        }
        SystemTime::now()
    }

    pub(crate) fn tick_count(&self, started: std::time::Instant) -> i32 {
        #[cfg(test)]
        if let Some((_, ticks)) = self.fixed {
            return ticks;
        }
        started.elapsed().as_millis() as i32
    }

    pub(crate) fn call(
        &self,
        machine: &mut Machine,
        member: ClockMember,
        args: &[Value],
    ) -> Result<Value, Fault> {
        use ClockMember::*;
        use Value::{Long, TimeSpan};
        match (member, args) {
            (Now, []) => date_at(self.now()),
            (Minute | Second, [address]) => {
                let seconds =
                    ticks(machine.read_address(*address).ok_or(Fault::Reference)?)? / SECOND;
                let unit = if member == Minute { 60 } else { 1 };
                Ok(Value::Int((seconds / unit % 60) as i32))
            }
            (Ticks | Date, [address]) => {
                let n = ticks(machine.read_address(*address).ok_or(Fault::Reference)?)?;
                Ok(if member == Ticks {
                    Long(n)
                } else {
                    Value::DateTimeTicks(n / DAY * DAY)
                })
            }
            (Subtract, [a, b]) => Ok(TimeSpan(ticks(*a)? - ticks(*b)?)),
            (Add, [TimeSpan(a), TimeSpan(b)]) => {
                a.checked_add(*b).map(TimeSpan).ok_or(Fault::TimeOverflow)
            }
            (Greater, [TimeSpan(a), TimeSpan(b)]) => Ok(Value::Int(i32::from(a > b))),
            (Milliseconds, [address]) => {
                let Some(TimeSpan(n)) = machine.read_address(*address) else {
                    return Err(Fault::Reference);
                };
                let limit = (i64::MAX / MILLISECOND) as f64;
                Ok(Value::Double(
                    (n as f64 / MILLISECOND as f64)
                        .clamp(-limit, limit)
                        .to_bits(),
                ))
            }
            // Failed value construction falls back to the regular constructor call.
            (FromComponents | FromTicks, [_, params @ ..]) => {
                construct(member, params)?;
                Err(Fault::InvalidSignature)
            }
            _ => Err(Fault::InvalidSignature),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use ClockMember::*;
    use Value::{DateTime, Int, TimeSpan};

    #[test]
    fn epoch_and_fractional_dates_share_one_tick_scale() {
        let mut machine = Machine::new(10);
        let date = date_at(UNIX_EPOCH + Duration::from_nanos(1234567)).unwrap();
        assert_eq!(date, Value::DateTimeTicks(621355968000012345));
        assert_eq!(
            Clock::default().call(&mut machine, Subtract, &[DateTime(0), date]),
            Ok(TimeSpan(-12345))
        );
        let array = machine.service_array(1, TimeSpan(-12345)).unwrap();
        let Value::Reference(id) = array else {
            panic!()
        };
        assert_eq!(
            Clock::default().call(&mut machine, Milliseconds, &[Value::ArrayAddress(id, 0)]),
            Ok(Value::Double((-1.2345f64).to_bits()))
        );
    }

    #[test]
    fn spans_preserve_sign_and_reject_overflow() {
        let mut machine = Machine::new(10);
        assert_eq!(
            construct(FromComponents, &[Int(1), Int(-61), Int(59)]),
            Ok(TimeSpan(-SECOND))
        );
        assert_eq!(
            construct(FromComponents, &[Int(i32::MAX), Int(0), Int(0)]),
            Err(Fault::ArgumentOutOfRange)
        );
        assert_eq!(
            Clock::default().call(&mut machine, Add, &[TimeSpan(i64::MAX), TimeSpan(1)]),
            Err(Fault::TimeOverflow)
        );
        assert_eq!(
            Clock::default().call(&mut machine, Greater, &[TimeSpan(-1), TimeSpan(0)]),
            Ok(Int(0))
        );
    }
}
