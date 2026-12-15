//! Binary data and read-only assembly resources. Aliases share a cursor, independent opens do not.
use crate::metadata::binary::Member;
use crate::vm::{Fault, Machine, Value};
use std::borrow::Cow;
use std::ops::Range;

/// Earlier checkpoints represented byte arrays as arrays of integer values.
pub(crate) fn nul_terminated_utf8(machine: &Machine, array: Value) -> Option<Cow<'_, str>> {
    if let Some(bytes) = machine.bytes(array) {
        let prefix = bytes.split(|&v| v == 0).next()?;
        return std::str::from_utf8(prefix).ok().map(Cow::Borrowed);
    }
    let values = machine.array(array)?;
    let prefix = values.split(|v| *v == Value::Int(0)).next()?;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(prefix.len()).ok()?;
    for &value in prefix {
        let Value::Int(byte) = value else { return None };
        bytes.push(u8::try_from(byte).ok()?);
    }
    String::from_utf8(bytes).ok().map(Cow::Owned)
}

pub(crate) fn range(offset: i32, count: i32, len: usize) -> Result<Range<usize>, Fault> {
    let start = usize::try_from(offset).map_err(|_| Fault::InvalidRange)?;
    let size = usize::try_from(count).map_err(|_| Fault::InvalidRange)?;
    let end = start
        .checked_add(size)
        .filter(|&end| end <= len)
        .ok_or(Fault::InvalidRange)?;
    Ok(start..end)
}

pub(crate) fn decode_unicode(
    machine: &mut Machine,
    array: Value,
    offset: i32,
    count: i32,
) -> Result<String, Fault> {
    let len = machine.bytes(array).ok_or(Fault::Reference)?.len();
    let span = range(offset, count, len)?;
    machine.charge(span.len())?;
    let bytes = &machine.bytes(array).ok_or(Fault::Reference)?[span];
    let mut pairs = bytes.chunks_exact(2);
    let mut out = String::new();
    out.try_reserve(
        bytes
            .len()
            .div_ceil(2)
            .checked_mul(3)
            .ok_or(Fault::Budget)?,
    )
    .map_err(|_| Fault::Budget)?;
    for ch in char::decode_utf16(pairs.by_ref().map(|b| u16::from_le_bytes([b[0], b[1]]))) {
        out.push(ch.unwrap_or(char::REPLACEMENT_CHARACTER));
    }
    if !pairs.remainder().is_empty() {
        out.push(char::REPLACEMENT_CHARACTER)
    }
    Ok(out)
}

pub(crate) fn call(
    machine: &mut Machine,
    streams: &[Option<&[u8]>],
    member: Member,
    args: &[Value],
) -> Result<Value, Fault> {
    use Member::*;
    use Value::{Int, Long};
    match (member, args) {
        (Unicode, []) => return Ok(Value::UnicodeEncoding),
        (ToInt32 | ToSingle, [array, Int(offset)]) => {
            let data = machine.bytes(*array).ok_or(Fault::Reference)?;
            let bytes = data[range(*offset, 4, data.len())?]
                .try_into()
                .map_err(|_| Fault::InvalidRange)?;
            return Ok(if member == ToInt32 {
                Int(i32::from_le_bytes(bytes))
            } else {
                Value::Float(u32::from_le_bytes(bytes))
            });
        }
        _ => {}
    }
    let (&handle, params) = args.split_first().ok_or(Fault::InvalidSignature)?;
    let (stream, position) = machine.stream(handle).ok_or(Fault::Reference)?;
    let data = streams
        .get(stream)
        .copied()
        .flatten()
        .ok_or(Fault::Reference)?;
    let len = i64::try_from(data.len()).map_err(|_| Fault::Budget)?;
    match (member, params) {
        (Length, []) => Ok(Long(len)),
        (Position, []) => Ok(Long(position)),
        (Seek, [Long(offset), Int(origin)]) => {
            let base = match origin {
                0 => 0,
                1 => position,
                2 => len,
                _ => return Err(Fault::InvalidRange),
            };
            let next = base.checked_add(*offset).ok_or(Fault::StreamIo)?;
            machine.set_position(handle, next)?;
            Ok(Long(next))
        }
        (Read, [array, Int(offset), Int(count)]) => {
            let size = machine.bytes(*array).ok_or(Fault::Reference)?.len();
            let span = range(*offset, *count, size)?;
            // Seeking past EOF is valid. Short reads leave the rest of the destination intact.
            if position >= len || span.is_empty() {
                return Ok(Int(0));
            }
            let source = &data[position as usize..];
            let n = span.len().min(source.len());
            machine.charge(n)?;
            machine.set_position(handle, position + n as i64)?;
            machine.bytes_mut(*array).ok_or(Fault::Reference)?[span][..n]
                .copy_from_slice(&source[..n]);
            Ok(Int(n as i32))
        }
        _ => Err(Fault::InvalidSignature),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Member::*;
    use Value::{Int, Long};
    #[test]
    fn native_paths_accept_current_and_legacy_byte_arrays() {
        let mut machine = Machine::new(32);
        let data = b"a.wav\0\xff";
        let bytes = machine.byte_array(data).unwrap();
        let legacy = machine.service_array(data.len(), Int(0)).unwrap();
        for (slot, &byte) in machine.array_mut(legacy).unwrap().iter_mut().zip(data) {
            *slot = Int(i32::from(byte));
        }
        for array in [bytes, legacy] {
            assert_eq!(
                nul_terminated_utf8(&machine, array).as_deref(),
                Some("a.wav")
            );
        }
        machine.array_mut(legacy).unwrap()[0] = Int(256);
        assert!(nul_terminated_utf8(&machine, legacy).is_none());
    }

    #[test]
    fn seek_and_short_reads_preserve_cursor_and_buffer_contracts() {
        let mut m = Machine::new(100);
        let stream = m.open_stream(0).unwrap();
        let alias = stream;
        let other = m.open_stream(0).unwrap();
        let dst = m.byte_array(&[42; 5]).unwrap();
        let resources = [Some(&b"abc"[..])];
        let mut invoke = |member, args: &[Value]| call(&mut m, &resources, member, args);
        assert_eq!(invoke(Length, &[stream]), Ok(Long(3)));
        assert_eq!(invoke(Seek, &[stream, Long(-2), Int(2)]), Ok(Long(1)));
        assert_eq!(invoke(Read, &[alias, dst, Int(1), Int(4)]), Ok(Int(2)));
        assert_eq!(invoke(Read, &[stream, dst, Int(0), Int(1)]), Ok(Int(0)));
        assert_eq!(invoke(Position, &[other]), Ok(Long(0)));
        assert_eq!(
            invoke(Seek, &[stream, Long(-4), Int(1)]),
            Err(Fault::StreamIo)
        );
        assert_eq!(
            invoke(Seek, &[stream, Long(i64::MAX), Int(1)]),
            Err(Fault::StreamIo)
        );
        assert_eq!(
            invoke(Seek, &[stream, Long(0), Int(3)]),
            Err(Fault::InvalidRange)
        );
        assert_eq!(invoke(Position, &[stream]), Ok(Long(3)));
        assert_eq!(
            invoke(Seek, &[stream, Long(i64::MAX), Int(0)]),
            Ok(Long(i64::MAX))
        );
        assert_eq!(invoke(Read, &[stream, dst, Int(0), Int(1)]), Ok(Int(0)));
        for (offset, count) in [(-1, 1), (0, -1), (5, 1), (i32::MAX, i32::MAX)] {
            assert_eq!(
                invoke(Read, &[other, dst, Int(offset), Int(count)]),
                Err(Fault::InvalidRange)
            );
        }
        assert_eq!(invoke(Position, &[other]), Ok(Long(0)));
        assert_eq!(m.bytes(dst).unwrap(), &[42, b'b', b'c', 42, 42]);
    }
    #[test]
    fn insufficient_budget_never_partially_commits_a_read() {
        let mut m = Machine::new(4);
        let stream = m.open_stream(0).unwrap();
        let dst = m.byte_array(&[7; 3]).unwrap();
        assert_eq!(
            call(
                &mut m,
                &[Some(b"abc")],
                Read,
                &[stream, dst, Int(0), Int(3)]
            ),
            Err(Fault::Budget)
        );
        assert_eq!(m.stream(stream), Some((0, 0)));
        assert_eq!(m.bytes(dst).unwrap(), &[7; 3]);
    }
    #[test]
    fn conversions_preserve_bits_and_respect_byte_ranges() {
        let mut m = Machine::new(100);
        let b = m.byte_array(&[0, 1, 0, 192, 255]).unwrap();
        assert_eq!(call(&mut m, &[], ToInt32, &[b, Int(1)]), Ok(Int(-4194303)));
        assert_eq!(
            call(&mut m, &[], ToSingle, &[b, Int(1)]),
            Ok(Value::Float(0xffc00001))
        );
        assert_eq!(
            call(&mut m, &[], ToSingle, &[b, Int(2)]),
            Err(Fault::InvalidRange)
        );
        let utf = m.byte_array(&[42, 0x3d, 0xd8, 0, 0xde, 0, 0, 1]).unwrap();
        assert_eq!(decode_unicode(&mut m, utf, 1, 7).unwrap(), "😀\0�");
    }
}
