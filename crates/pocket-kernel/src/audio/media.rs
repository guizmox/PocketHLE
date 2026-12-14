//! Local media decoding. Only complete clips are handed to the shared mixer.
use super::{mp3, wave, wma, AudioEngine, GuestFormat, VoiceParams};
use lewton::inside_ogg::OggStreamReader;
use std::io::Cursor;

pub(super) const MAX_SAMPLES: usize = 8 * 1024 * 1024;
const MAX_GROUP_SAMPLES: usize = 16 * 1024 * 1024;

fn vorbis(data: &[u8]) -> Option<(GuestFormat, Vec<i16>)> {
    let mut stream = OggStreamReader::new(Cursor::new(data)).ok()?;
    let serial = stream.stream_serial();
    let format = GuestFormat {
        sample_rate: stream.ident_hdr.audio_sample_rate,
        channels: u16::from(stream.ident_hdr.audio_channels),
        bits_per_sample: 16,
    };
    if !(1..=2).contains(&format.channels) {
        return None;
    }
    let mut pcm = Vec::new();
    while let Some(packet) = stream.read_dec_packet_itl().ok()? {
        if stream.stream_serial() != serial || packet.len() > MAX_SAMPLES - pcm.len() {
            return None;
        }
        pcm.try_reserve(packet.len()).ok()?;
        pcm.extend(packet);
    }
    Some((format, pcm))
}

fn decode(data: &[u8]) -> Option<(GuestFormat, Vec<i16>)> {
    if data.len() > 8 * 1024 * 1024 {
        return None;
    }
    let (mut format, pcm) = match data.get(..4)? {
        b"RIFF" => {
            let size = u32::from_le_bytes(data.get(4..8)?.try_into().ok()?) as usize;
            let riff = data.get(..size.checked_add(8)?)?;
            wave::decode_limited(riff, MAX_SAMPLES)?
        }
        b"OggS" => vorbis(data)?,
        _ if data.starts_with(&wmv_decoder::asf::GUID_ASF_HEADER.0) => wma::decode(data)?,
        _ if data.starts_with(b"ID3") || (data[0] == 0xff && data[1] & 0xe6 == 0xe2) => {
            mp3::decode(data)?
        }
        _ => return None,
    };
    if pcm.is_empty()
        || !(1..=2).contains(&format.channels)
        || !(1..=192000).contains(&format.sample_rate)
        || !pcm
            .chunks_exact(usize::from(format.channels))
            .remainder()
            .is_empty()
    {
        return None;
    }
    format.bits_per_sample = 16;
    Some((format, pcm))
}

impl AudioEngine {
    /// Decode off the mixer lock. Publish paused clips atomically so autoStart=false
    /// cannot leak the first audio buffer to the host before play().
    pub fn replace_media_voice(
        &self,
        data: &[u8],
        params: VoiceParams,
        paused: bool,
    ) -> Option<u32> {
        let (format, samples) = decode(data)?;
        let mut shared = self.shared.lock().ok()?;
        let retained: usize = shared
            .voices
            .iter()
            .filter(|v| v.group != params.group)
            .map(|v| v.samples.len())
            .sum();
        if retained.saturating_add(samples.len()) > MAX_GROUP_SAMPLES {
            return None;
        }
        shared.stop_voice_group(params.group);
        shared.add_voice(samples, format, params);
        shared.voices.last_mut()?.paused = paused;
        Some(format.sample_rate)
    }

    /// Paused voices remain present. The mixer removes a finished one-shot.
    pub fn has_voice_group(&self, group: u32) -> bool {
        self.shared
            .lock()
            .is_ok_and(|s| s.voices.iter().any(|v| v.group == group))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // Generated 440 Hz mono sine, 22.05 kHz. No game assets.
    const TONE: &[u8] = include_bytes!("fixtures/tone.ogg");
    // Single silent ASF packet. Only the WAVEFORMATEX codec tag changes.
    const SILENCE: &[u8] = include_bytes!("fixtures/silence.wma");

    #[test]
    fn vorbis_and_wma_are_selected_by_contents() {
        let (fmt, samples) = decode(TONE).unwrap();
        assert_eq!((fmt.channels, fmt.sample_rate), (1, 22050));
        assert!(samples.iter().any(|&v| v > 1000));
        for tag in [0x160u16, 0x161] {
            let mut data = SILENCE.to_vec();
            data[212..214].copy_from_slice(&tag.to_le_bytes());
            let (fmt, samples) = decode(&data).unwrap();
            assert_eq!((fmt.channels, fmt.sample_rate), (1, 22050));
            assert!(samples.iter().all(|&v| v == 0));
        }
    }

    #[test]
    fn rejected_media_preserves_the_previous_voice() {
        let e = AudioEngine::new();
        assert_eq!(
            e.replace_media_voice(TONE, VoiceParams::default(), false),
            Some(22050)
        );
        for bad in [
            &SILENCE[..SILENCE.len() - 1],
            &TONE[..20],
            b"RIFF" as &[u8],
            b"unknown",
        ] {
            assert!(e
                .replace_media_voice(bad, VoiceParams::default(), false)
                .is_none());
        }
        let mut out = [0; 2048];
        e.tap().drain_into(&mut out);
        assert!(out.iter().any(|&v| v != 0));
    }

    #[test]
    fn asf_rejects_fragmented_and_encrypted_streams() {
        let mut encrypted = SILENCE.to_vec();
        // Stream Properties starts after the header and File Properties.
        encrypted[134 + 73] |= 0x80;
        assert!(decode(&encrypted).is_none());
        let mut fragment = SILENCE.to_vec();
        let packet_start = fragment.len() - 128;
        fragment[packet_start + 10] = 1;
        assert!(decode(&fragment).is_none());
    }

    #[test]
    fn pcm_is_normalized_to_signed_16_bit() {
        for (bits, raw, want) in [
            (8u16, [0, 128, 255, 1], vec![-32768, 0, 32512, -32512]),
            (16, [0, 128, 255, 127], vec![-32768, 32767]),
        ] {
            let mut wav = b"RIFF\x28\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
            wav.extend(8000u32.to_le_bytes());
            wav.extend((8000 * u32::from(bits / 8)).to_le_bytes());
            wav.extend((bits / 8).to_le_bytes());
            wav.extend(bits.to_le_bytes());
            wav.extend(b"data\x04\0\0\0");
            wav.extend(raw);
            let (fmt, samples) = decode(&wav).unwrap();
            assert_eq!(fmt.bits_per_sample, 16);
            assert_eq!(samples, want);
        }
    }
}
