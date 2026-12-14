//! Local, fixed-packet ASF with a single WMA Standard stream.
//! Feed complete codec blocks directly. Never allocate from an ASF
//! fragment's declared object size, or concatenate unrelated streams.
use super::{media::MAX_SAMPLES, GuestFormat};
use std::io::Cursor;
use wmv_decoder::{
    asf::{AsfFile, GUID_STREAM_PROPERTIES, GUID_STREAM_TYPE_AUDIO},
    wma::WmaDecoder,
};

fn take<'a>(input: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    let (head, rest) = input.split_at_checked(n)?;
    *input = rest;
    Some(head)
}

// ASF length fields use two bits to select absent, byte, word or DWORD.
fn field(input: &mut &[u8], kind: u8) -> Option<usize> {
    let len = [0, 1, 2, 4][usize::from(kind & 3)];
    let mut b = [0; 4];
    b[..len].copy_from_slice(take(input, len)?);
    Some(u32::from_le_bytes(b) as usize)
}

fn header(data: &[u8]) -> Option<AsfFile> {
    // Validate object boundaries before handing offsets to the ASF reader.
    let end = usize::try_from(u64::from_le_bytes(data.get(16..24)?.try_into().ok()?)).ok()?;
    let mut objects = data.get(30..end)?;
    let mut audio = false;
    while !objects.is_empty() {
        let size =
            usize::try_from(u64::from_le_bytes(objects.get(16..24)?.try_into().ok()?)).ok()?;
        if size < 24 {
            return None;
        }
        let obj = take(&mut objects, size)?;
        if obj.starts_with(&GUID_STREAM_PROPERTIES.0) {
            if audio || !obj.get(24..)?.starts_with(&GUID_STREAM_TYPE_AUDIO.0) || obj.len() < 94 {
                return None;
            }
            audio = true;
            // Stream Properties: fixed header followed by WAVEFORMATEX.
            let type_len = u32::from_le_bytes(obj[64..68].try_into().ok()?) as usize;
            let flags = u16::from_le_bytes(obj[72..74].try_into().ok()?);
            if !(16..=obj.len() - 78).contains(&type_len) || flags & 0x8000 != 0 {
                return None;
            }
            let rate = u32::from_le_bytes(obj[86..90].try_into().ok()?);
            if !(1..=1_000_000).contains(&rate) {
                return None;
            }
        }
    }
    let file = AsfFile::open(&mut Cursor::new(data)).ok()?;
    if !audio
        || file.min_packet_size != file.packet_size
        || !(16..=65536).contains(&file.packet_size)
    {
        return None;
    }
    Some(file)
}

fn payloads(
    mut packet: &[u8],
    stream: u8,
    mut push: impl FnMut(&[u8]) -> Option<()>,
) -> Option<()> {
    let size = packet.len();
    if packet.first()? & 0x80 != 0 {
        let extra = usize::from(packet[0] & 15);
        take(&mut packet, 1 + extra)?;
    }
    // Packet flags select length, sequence and padding widths. Property
    // flags select the object number, fragment offset and replicated data.
    let flags = take(&mut packet, 1)?[0];
    let props = take(&mut packet, 1)?[0];
    let len = field(&mut packet, flags >> 5)?;
    field(&mut packet, flags >> 1)?;
    let padding = field(&mut packet, flags >> 3)?;
    take(&mut packet, 6)?;
    let end = if len == 0 { size } else { len };
    if end > size {
        return None;
    }
    packet = packet.get(..end.checked_sub(padding)?.checked_sub(size - packet.len())?)?;
    let multiple = flags & 1 != 0;
    let count = if multiple {
        take(&mut packet, 1)?[0]
    } else {
        1
    };
    if count & 63 == 0 {
        return None;
    }
    for _ in 0..(count & 63) {
        if take(&mut packet, 1)?[0] & 127 != stream {
            return None;
        }
        field(&mut packet, props >> 4)?;
        if field(&mut packet, props >> 2)? != 0 {
            return None;
        }
        let n = field(&mut packet, props)?;
        let replicated = take(&mut packet, n)?;
        if n != 0 && n < 8 {
            return None;
        }
        let bytes = if multiple {
            field(&mut packet, count >> 6)?
        } else {
            packet.len()
        };
        if bytes == 0
            || (n >= 8 && u32::from_le_bytes(replicated[..4].try_into().ok()?) as usize != bytes)
        {
            return None;
        }
        push(take(&mut packet, bytes)?)?;
    }
    packet.is_empty().then_some(())
}

pub(super) fn decode(data: &[u8]) -> Option<(GuestFormat, Vec<i16>)> {
    let file = header(data)?;
    let info = file.audio_streams.first()?;
    if !matches!(info.format_tag, 0x0160 | 0x0161)
        || info.ds_span > 1
        || !(1..=2).contains(&info.channels)
        || !(8000..=48000).contains(&info.sample_rate)
        || info.block_align == 0
    {
        return None;
    }
    let format = GuestFormat {
        channels: info.channels,
        sample_rate: info.sample_rate,
        bits_per_sample: 16,
    };
    let mut decoder = WmaDecoder::new(info).ok()?;
    let mut pcm = Vec::new();
    let mut feed = |block: &[u8]| -> Option<()> {
        if let Some(frame) = decoder.decode_packet(block, 0).ok()? {
            if frame.sample_rate != format.sample_rate
                || frame.channels != format.channels
                || frame.samples.len() > MAX_SAMPLES - pcm.len()
            {
                return None;
            }
            pcm.try_reserve(frame.samples.len()).ok()?;
            pcm.extend(
                frame
                    .samples
                    .into_iter()
                    .map(|x| (x * 32768.0).round() as i16),
            );
        }
        Some(())
    };
    if file.packet_count == 0 {
        return None;
    }
    let width = usize::from(info.block_align);
    let size = file.packet_size as usize;
    let len = usize::try_from(file.packet_count).ok()?.checked_mul(size)?;
    let packets = data
        .get(usize::try_from(file.data_offset).ok()?..)?
        .get(..len)?;
    for packet in packets.chunks_exact(size) {
        payloads(packet, info.stream_number, |bytes| {
            let blocks = bytes.chunks_exact(width);
            if !blocks.remainder().is_empty() {
                return None;
            }
            for block in blocks {
                feed(block)?;
            }
            Some(())
        })?;
    }
    feed(&[])?;
    Some((format, pcm))
}
