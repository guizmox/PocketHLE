//! Drive a Compact Framework session through the frontends' existing frames and input.

use crate::Session;
use pocket_kernel::accelerometer;
use pocket_kernel::accelerometer::TiltAxes;
use pocket_kernel::{Framebuffer, InputEvent};
use std::path::Path;
use std::time::{Duration, Instant};

// Device setup and explicit scene rebuilds may generate geometry in managed loops.
pub(crate) const GEOMETRY_BUDGET: usize = 4_000_000;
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
    poll: impl FnMut(&mut Vec<InputEvent>, &mut Vec<CaptureRequest>) -> Poll,
    present: impl FnMut(&Framebuffer),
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
    // Modal calls borrow the same host callbacks as the outer event loop.
    let poll = std::cell::RefCell::new(poll);
    let present = std::cell::RefCell::new(present);
    let stopped = std::cell::Cell::new(false);
    let redraw = std::cell::Cell::new(false);
    let dialog = |message: &str| {
        let accepted = crate::dialog::show(
            options.size,
            message,
            &mut *poll.borrow_mut(),
            &mut *present.borrow_mut(),
        );
        stopped.set(!accepted);
        redraw.set(true);
        accepted
    };
    let fresh = options.restore.is_none();
    let setup_budget = if crate::graphics_api(&bytes) == Some("Direct3D Mobile") {
        GEOMETRY_BUDGET
    } else {
        INSTRUCTIONS_PER_CALLBACK
    };
    let mut session = match options.restore {
        Some(saved) => saved.restore(
            &bytes,
            options.size,
            options.save_root,
            executable.parent().map(Path::to_path_buf),
            (options.gpu_renderer, options.gles_internal_resolution),
        )?,
        None => Session::prepare(
            &bytes,
            options.size,
            setup_budget,
            options.save_root,
            options.guest_path,
            (options.gpu_renderer, options.gles_internal_resolution),
            executable.parent().map(Path::to_path_buf),
        )
        .map_err(|e| format!("Managed startup: {e:?}"))?,
    };
    session.set_dialog(&dialog);
    if fresh {
        let init = session.initialize(INSTRUCTIONS_PER_CALLBACK);
        if stopped.get() {
            return Ok(());
        }
        init.map_err(|e| format!("Managed startup: {e:?}"))?;
    }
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
            match poll.borrow_mut()(&mut events, &mut captures) {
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
                if let InputEvent::KeyDown { vk } | InputEvent::KeyUp { vk } = event {
                    session
                        .key_event(
                            i32::from(vk),
                            matches!(event, InputEvent::KeyDown { .. }),
                            INSTRUCTIONS_PER_CALLBACK,
                        )
                        .map_err(|e| format!("Managed key event: {e:?}"))?;
                    if !session.running() {
                        return Ok(());
                    }
                }
                match event {
                    InputEvent::KeyDown { vk: 0x1b } => {
                        session.key_press(27, INSTRUCTIONS_PER_CALLBACK)
                    }
                    InputEvent::Text { character } if character.len_utf16() == 1 => {
                        session.key_press(character as u16, INSTRUCTIONS_PER_CALLBACK)
                    }
                    // Pocket PC hardware buttons can drive the ring on
                    // frontends that do not forward a physical mouse wheel.
                    InputEvent::KeyDown { vk: 0xc1 } => {
                        session.navigation_wheel(120, INSTRUCTIONS_PER_CALLBACK)
                    }
                    InputEvent::KeyDown { vk: 0xc2 } => {
                        session.navigation_wheel(-120, INSTRUCTIONS_PER_CALLBACK)
                    }
                    InputEvent::MouseMessage {
                        message: 0x020a,
                        data,
                        ..
                    } => session.navigation_wheel(data, INSTRUCTIONS_PER_CALLBACK),
                    InputEvent::PointerDown { x, y } => {
                        session.pointer_down(x, y, INSTRUCTIONS_PER_CALLBACK)
                    }
                    InputEvent::PointerUp { x, y } => session.click(x, y, setup_budget),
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
            // The managed host copies the whole back buffer. Approximate
            // vertical retrace at 60 Hz unless a lower host limit applies.
            let presentation_interval = if session.copy_vsync() {
                Some(
                    interval
                        .unwrap_or_default()
                        .max(Duration::from_secs_f64(1. / 60.)),
                )
            } else {
                interval
            };
            if last_present
                .zip(presentation_interval)
                .is_none_or(|(last, interval)| now.duration_since(last) >= interval)
            {
                if let Some((next, size, pixels)) = session.frame() {
                    if redraw.replace(false) || next != generation {
                        crate::runtime::copy_frame(&mut framebuffer, size, pixels);
                        session.paint_controls(&mut framebuffer);
                        framebuffer.mark_dirty();
                        framebuffer.presentation_stats.record_present();
                        present.borrow_mut()(&framebuffer);
                        last_present = Some(now);
                        generation = next;
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(4));
        }
        Ok(())
    })();
    if stopped.get() {
        return Ok(());
    }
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

    #[test]
    #[ignore = "requires the eight SJ managed samples in POCKETHLE_D3DM_SAMPLES"]
    fn landscape_samples_relaunch_through_the_managed_host() {
        let directory =
            std::path::PathBuf::from(std::env::var_os("POCKETHLE_D3DM_SAMPLES").unwrap());
        let gpu = std::env::var_os("POCKETHLE_NETCF_TEST_GPU").is_some();
        // Keep one host thread across sessions to exercise native context teardown.
        for sample in [
            "Matrices",
            "Texture",
            "Meshes",
            "Lights",
            "Lighting",
            "Fractal",
            "Billboard",
            "Text3D",
            "Matrices",
        ] {
            let path = directory.join(format!("{sample}.exe"));
            let options = Options {
                size: (320, 240),
                restore: None,
                save_root: None,
                guest_path: None,
                tilt: None,
                accelerometer_to_arrows: false,
                gpu_renderer: gpu,
                gles_internal_resolution: 2,
                frame_rate_limit: None,
            };
            let mut polls = 0;
            let mut rendered = false;
            run(
                &path,
                options,
                |_, _| {
                    polls += 1;
                    if polls > 4 {
                        Poll::Stop
                    } else {
                        Poll::Continue
                    }
                },
                |frame| {
                    assert_eq!((frame.width, frame.height), (320, 240));
                    assert_eq!(frame.pixels.len(), 320 * 240 * 2);
                    rendered |= frame
                        .pixels
                        .chunks_exact(2)
                        .any(|p| p != &frame.pixels[..2]);
                },
                |_| {},
            )
            .unwrap_or_else(|error| panic!("{sample}: {error}"));
            assert_eq!(polls, 5, "{sample} exited early");
            assert!(rendered, "{sample} never presented geometry or text");
        }
    }

    #[test]
    #[ignore = "requires POCKETHLE_LIGHTS_EXE"]
    fn managed_d3dm_modal_prompts_precede_animated_lighting() {
        let path = std::env::var_os("POCKETHLE_LIGHTS_EXE").unwrap();
        let gpu = std::env::var_os("POCKETHLE_NETCF_TEST_GPU").is_some();
        let mut polls = 0;
        let mut frames = 0;
        let mut lit = 0;
        let mut first = None;
        let mut changed = false;
        let options = Options {
            size: (240, 320),
            restore: None,
            save_root: None,
            guest_path: None,
            tilt: None,
            accelerometer_to_arrows: false,
            gpu_renderer: gpu,
            gles_internal_resolution: 1,
            frame_rate_limit: None,
        };
        run(
            Path::new(&path),
            options,
            |events, _| {
                polls += 1;
                if polls <= 4 {
                    events.push(InputEvent::KeyDown { vk: 13 });
                }
                if polls == 11 {
                    events.push(InputEvent::KeyDown { vk: 27 });
                }
                if polls > 12 {
                    Poll::Stop
                } else {
                    Poll::Continue
                }
            },
            |frame| {
                frames += 1;
                if frames > 4 {
                    let initial = first.get_or_insert_with(|| frame.pixels.clone());
                    changed |= *initial != frame.pixels;

                    let turquoise = frame
                        .pixels
                        .chunks_exact(2)
                        .filter(|p| {
                            let c = u16::from_le_bytes([p[0], p[1]]);
                            (c >> 11) <= 5 && ((c >> 5) & 63) > 18 && (c & 31) > 9
                        })
                        .count();
                    if turquoise > 100 {
                        lit += 1;
                    }
                } else {
                    assert!(frame.pixels.windows(2).any(|p| p == [0, 0]));
                }
            },
            |_| {},
        )
        .unwrap();
        assert_eq!(polls, 11);
        assert_eq!(frames, 10);
        assert!(lit > 0 && changed);
    }
}
