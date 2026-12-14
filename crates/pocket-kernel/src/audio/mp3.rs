use super::{media::MAX_SAMPLES, GuestFormat};
use rmp3::{Decoder, Frame};

pub(super) fn decode(data: &[u8]) -> Option<(GuestFormat, Vec<i16>)> {
    let mut decoder = Decoder::new(data);
    let mut format = None;
    let mut samples = Vec::new();
    while let Some(frame) = decoder.next() {
        let Frame::Audio(audio) = frame else { continue };
        let current = GuestFormat {
            sample_rate: audio.sample_rate(),
            channels: audio.channels(),
            bits_per_sample: 16,
        };
        let first = format.get_or_insert(current);
        if first.sample_rate != current.sample_rate
            || first.channels != current.channels
            || audio.samples().len() > MAX_SAMPLES - samples.len()
        {
            return None;
        }
        samples.try_reserve(audio.samples().len()).ok()?;
        samples.extend_from_slice(audio.samples());
    }
    if samples.is_empty() {
        return None;
    }
    Some((format?, samples))
}

#[cfg(test)]
mod tests {
    use super::super::{AudioEngine, VoiceParams};
    #[test]
    fn paused_mp3_is_silent_and_one_shot_expires() {
        let engine = AudioEngine::new();
        let params = VoiceParams {
            group: 17,
            ..Default::default()
        };
        // MPEG-1 Layer III, 128 kbit/s, 44.1 kHz, silent stereo frames.
        let mut frame = [0; 417];
        frame[..4].copy_from_slice(&[0xff, 0xfb, 0x90, 0]);
        assert_eq!(
            engine.replace_media_voice(&frame.repeat(3), params, true),
            Some(44100)
        );
        assert!(engine
            .replace_media_voice(b"invalid", VoiceParams::default(), false)
            .is_none());
        let mut shared = engine.shared.lock().unwrap();
        super::super::mix_voices(&mut shared.voices, 44100);
        assert_eq!(shared.voices[0].position_q16, 0);
        drop(shared);
        let engine = engine.capture_snapshot().unwrap().restore().unwrap();
        assert!(engine.shared.lock().unwrap().voices[0].paused);
        engine.pause_voice_group(17, false);
        let mut shared = engine.shared.lock().unwrap();
        for _ in 0..4000 {
            super::super::mix_voices(&mut shared.voices, 44100);
        }
        drop(shared);
        assert!(!engine.has_voice_group(17));
    }
}
