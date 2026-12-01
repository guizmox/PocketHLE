//! Standard CE applets play their selected WAV through the shared mixer and VFS.
use super::*;
use pocket_kernel::system_sound::{
    self as settings, SoundCategory, SoundSelection, SystemEvent, EVENT_SOUND_STREAM,
};
fn submit_at_volume(
    kernel: &mut KernelState,
    bytes: &[u8],
    stream: u32,
    volume: u32,
    looped: bool,
) -> bool {
    let Some((format, samples)) = decode_pcm_wave(bytes) else {
        return false;
    };
    if samples.is_empty() || samples.len() % usize::from(format.channels) != 0 {
        return false;
    }
    kernel.audio.open_wave_stream(stream, format);
    kernel.audio.set_wave_volume(stream, volume);
    if looped {
        kernel.audio.queue_wave_loop(stream, samples, u32::MAX);
    } else {
        kernel.audio.push_wave_samples(stream, &samples);
    }
    kernel.audio.start();
    true
}

fn selected_bytes(kernel: &mut KernelState, sound: SoundSelection) -> Option<Vec<u8>> {
    match sound {
        SoundSelection::File(path) => kernel
            .vfs
            .read_file_bytes(&path, 16 * 1024 * 1024)
            .ok()
            .filter(|bytes| !bytes.is_empty()),
        SoundSelection::Silent => Some(Vec::new()),
        SoundSelection::Missing => None,
    }
}

pub(crate) fn play_event(kernel: &mut KernelState, event: SystemEvent) -> bool {
    if SoundCategory::Event.volume(&kernel.registry) == 0 {
        return true;
    }
    let sound = settings::event_sound(&kernel.registry, event);
    let Some(bytes) = selected_bytes(kernel, sound) else {
        return false;
    };
    if bytes.is_empty() {
        return true;
    }
    let played = submit_at_volume(
        kernel,
        &bytes,
        EVENT_SOUND_STREAM,
        SoundCategory::Event.volume(&kernel.registry),
        false,
    );
    log::debug!("CE system sound {event:?}: played={played}");
    played
}

pub(super) fn preview(
    kernel: &mut KernelState,
    registry: &pocket_kernel::registry::Registry,
) -> bool {
    let selection = settings::event_sound(registry, SystemEvent::Default);
    let Some(bytes) = selected_bytes(kernel, selection) else {
        return false;
    };
    bytes.is_empty()
        || submit_at_volume(
            kernel,
            &bytes,
            EVENT_SOUND_STREAM,
            SoundCategory::Event.volume(registry),
            false,
        )
}
