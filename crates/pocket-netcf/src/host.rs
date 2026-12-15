//! Drive a Compact Framework session through the frontends' existing frames and input.

use crate::Session;
use pocket_kernel::accelerometer;
use pocket_kernel::accelerometer::TiltAxes;
use pocket_kernel::{Framebuffer, InputEvent};
use std::path::Path;
use std::time::{Duration, Instant};

const INSTRUCTIONS_PER_CALLBACK: usize = 500_000;

#[derive(Default)]
struct Input {
    directions: [bool; 4],
    stick: [i16; 2],
    turns: usize,
}

impl Input {
    fn accept(&mut self, event: InputEvent) {
        match event {
            InputEvent::KeyDown { vk } | InputEvent::KeyUp { vk } => {
                if let Some(index) = vk.checked_sub(0x25).filter(|index| *index < 4) {
                    self.directions[usize::from(index)] =
                        matches!(event, InputEvent::KeyDown { .. });
                }
            }
            InputEvent::KeyboardRotation { turns } => self.turns = usize::from(turns % 4),
            InputEvent::TouchSteeringPosition { x, y } => self.stick = [x, y],
            _ => {}
        }
    }

    fn acceleration(&self, tilt: Option<TiltAxes>) -> [f32; 3] {
        let Some(axes) = tilt else {
            // The host reports the force opposing gravity. Managed GVector
            // uses the opposite horizontal sign for physical screen tilt.
            return accelerometer::sample()
                .map(|[x, y, z]| accelerometer::undo_display_rotation([-x, y, z], self.turns))
                .unwrap_or(crate::sensors::UPRIGHT_ACCELERATION);
        };
        let held = accelerometer::display_directions(
            [1, 2, 3, 0].map(|index| self.directions[index]),
            self.turns,
        );
        let [x, y, z] = accelerometer::simulated_axes(axes, held, self.stick);
        // Start upright for managed games that use the screen-plane gravity.
        [x, z, -y]
    }
}

pub enum Poll {
    Continue,
    Stop,
    Discard,
}
/// Completion runs on the emulation thread; it must move plain checkpoint data
/// to a background writer, never move native resources to that writer.
pub struct CaptureRequest {
    environment: std::collections::BTreeMap<String, String>,
    complete: Option<Box<dyn FnOnce(Result<crate::snapshot::ManagedSnapshot, String>) + Send>>,
}
impl CaptureRequest {
    pub fn new(
        environment: std::collections::BTreeMap<String, String>,
        complete: impl FnOnce(Result<crate::snapshot::ManagedSnapshot, String>) + Send + 'static,
    ) -> Self {
        Self {
            environment,
            complete: Some(Box::new(complete)),
        }
    }
    fn capture(mut self, session: &Session<'_>, elapsed: u64) {
        let result = session.checkpoint(elapsed, std::mem::take(&mut self.environment));
        if let Some(complete) = self.complete.take() {
            complete(result);
        }
    }
}
impl Drop for CaptureRequest {
    fn drop(&mut self) {
        if let Some(complete) = self.complete.take() {
            complete(Err("Managed snapshot capture was interrupted".into()));
        }
    }
}
pub struct Options {
    pub size: (u32, u32),
    pub restore: Option<crate::snapshot::ManagedSnapshot>,
    pub save_root: Option<std::path::PathBuf>,
    pub guest_path: Option<String>,
    pub tilt: Option<TiltAxes>,
    pub accelerometer_to_arrows: bool,
    pub gpu_renderer: bool,
    pub gles_internal_resolution: u8,
    pub frame_rate_limit: Option<u32>,
}

pub fn run(
    executable: &Path,
    options: Options,
    mut poll: impl FnMut(&mut Vec<InputEvent>, &mut Vec<CaptureRequest>) -> Poll,
    mut present: impl FnMut(&Framebuffer),
    audio_ready: impl FnOnce(&mut pocket_kernel::AudioEngine),
) -> Result<(), String> {
    use std::io::Read;
    const MAX_IMAGE: u64 = 32 * 1024 * 1024;
    let file =
        std::fs::File::open(executable).map_err(|error| format!("Open managed image: {error}"))?;
    let mut bytes = Vec::new();
    file.take(MAX_IMAGE + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("Read managed image: {error}"))?;
    if bytes.len() as u64 > MAX_IMAGE {
        return Err("Managed image exceeds the 32 MiB limit".into());
    }
    let offset = options.restore.as_ref().map_or(0, |s| s.elapsed_ms());
    let mut session = match options.restore {
        Some(saved) => saved.restore(
            &bytes,
            options.size,
            options.save_root,
            executable.parent().map(Path::to_path_buf),
            (options.gpu_renderer, options.gles_internal_resolution),
        )?,
        None => Session::start_in(
            &bytes,
            options.size,
            INSTRUCTIONS_PER_CALLBACK,
            options.save_root,
            options.guest_path,
            (options.gpu_renderer, options.gles_internal_resolution),
            executable.parent().map(Path::to_path_buf),
        )
        .map_err(|e| format!("Managed startup: {e:?}"))?,
    };
    audio_ready(session.audio());
    let mut framebuffer = Framebuffer::new(options.size.0, options.size.1);
    let mut generation = 0;
    let mut input = Input::default();
    let mut events = Vec::new();
    let start = Instant::now();
    let mut last_present = None;
    let mut captures = Vec::new();
    let mut discard = false;
    let interval = options
        .frame_rate_limit
        .filter(|fps| *fps > 0)
        .map(|fps| Duration::from_secs_f64(1.0 / f64::from(fps)));
    let run = (|| {
        while session.running() {
            match poll(&mut events, &mut captures) {
                Poll::Continue => {}
                Poll::Stop => break,
                Poll::Discard => {
                    discard = true;
                    break;
                }
            }
            for request in captures.drain(..) {
                request.capture(
                    &session,
                    offset.saturating_add(start.elapsed().as_millis() as u64),
                );
            }
            for event in events.drain(..) {
                match event {
                    InputEvent::KeyDown { vk: 0x1b } => {
                        session.key_press(27, INSTRUCTIONS_PER_CALLBACK)
                    }
                    InputEvent::Text { character } if character.len_utf16() == 1 => {
                        session.key_press(character as u16, INSTRUCTIONS_PER_CALLBACK)
                    }
                    InputEvent::PointerDown { x, y } => {
                        session.pointer_down(x, y, INSTRUCTIONS_PER_CALLBACK)
                    }
                    InputEvent::PointerUp { x, y } => {
                        session.click(x, y, INSTRUCTIONS_PER_CALLBACK)
                    }
                    _ => {
                        input.accept(event);
                        continue;
                    }
                }
                .map_err(|error| format!("Managed input: {error:?}"))?;
                if !session.running() {
                    return Ok(());
                }
            }
            session.set_acceleration(if options.accelerometer_to_arrows {
                crate::sensors::UPRIGHT_ACCELERATION
            } else {
                input.acceleration(options.tilt)
            });
            let now = Instant::now();
            session
                .tick(
                    offset.saturating_add(now.duration_since(start).as_millis() as u64),
                    INSTRUCTIONS_PER_CALLBACK,
                )
                .map_err(|error| format!("Managed event: {error:?}"))?;
            if last_present
                .zip(interval)
                .is_none_or(|(last, interval)| now.duration_since(last) >= interval)
            {
                if let Some((next, size, pixels)) = session.frame() {
                    if next != generation && size == options.size {
                        framebuffer.pixels.copy_from_slice(pixels);
                        session.paint_controls(&mut framebuffer);
                        framebuffer.mark_dirty();
                        framebuffer.presentation_stats.record_present();
                        present(&framebuffer);
                        last_present = Some(now);
                        generation = next;
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(4));
        }
        Ok(())
    })();
    let close = if discard {
        Ok(())
    } else {
        session
            .close(INSTRUCTIONS_PER_CALLBACK)
            .map_err(|error| format!("Managed shutdown: {error:?}"))
    };
    if let (Err(_), Err(error)) = (&run, &close) {
        log::warn!("{error}");
    }
    run.and(close)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn managed_input_uses_the_selected_tilt_axes() {
        let mut input = Input::default();
        input.accept(InputEvent::KeyDown { vk: 0x27 });
        assert_eq!(input.acceleration(Some(TiltAxes::Horizontal))[0], 4.9);
        input.accept(InputEvent::KeyUp { vk: 0x27 });
        input.accept(InputEvent::TouchSteeringPosition { x: 0, y: -1000 });
        assert_eq!(input.acceleration(Some(TiltAxes::Horizontal))[2], 0.0);
        assert_eq!(input.acceleration(Some(TiltAxes::Both))[2], -4.9);
        accelerometer::publish(true, Some([1.0, 2.0, 3.0]));
        assert_eq!(input.acceleration(None), [-1.0, 2.0, 3.0]);
        for (turns, expected) in [
            [-1.0, 2.0, 3.0],
            [2.0, 1.0, 3.0],
            [1.0, -2.0, 3.0],
            [-2.0, -1.0, 3.0],
        ]
        .into_iter()
        .enumerate()
        {
            input.accept(InputEvent::KeyboardRotation { turns: turns as u8 });
            assert_eq!(input.acceleration(None), expected);
        }
        accelerometer::publish(false, None);
    }
}
