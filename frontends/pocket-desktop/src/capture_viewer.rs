//! Local capture playback. The worker owns all decoder/audio contexts; the UI
//! owns its texture. One replaceable frame slot bounds memory even while hidden.
use eframe::egui::{self, ColorImage, TextureHandle, Vec2};
use std::{
    path::PathBuf,
    sync::{mpsc, Arc, Mutex},
    time::Duration,
};

enum Command {
    #[cfg_attr(not(feature = "video-static"), allow(dead_code))]
    Seek(f64),
    Stop,
}
#[derive(Default)]
struct Snapshot {
    image: Option<ColorImage>,
    dimensions: [usize; 2],
    duration: f64,
    position: f64,
    error: Option<String>,
    ready: bool,
}
pub struct Viewer {
    title: String,
    fullscreen: bool,
    previous_fullscreen: Option<bool>,
    context: egui::Context,
    scrub_position: Option<f64>,
    command: mpsc::Sender<Command>,
    snapshot: Arc<Mutex<Snapshot>>,
    texture: Option<TextureHandle>,
    worker: Option<std::thread::JoinHandle<()>>,
}
#[derive(Debug, PartialEq)]
enum ViewerAction {
    EnterFullscreen,
    LeaveFullscreen,
    Close,
}

fn viewer_action(fullscreen: bool, actions: &[String], escape: bool) -> Option<ViewerAction> {
    if escape || actions.iter().any(|a| a == "North") {
        Some(if fullscreen {
            ViewerAction::LeaveFullscreen
        } else {
            ViewerAction::Close
        })
    } else if !fullscreen && actions.iter().any(|a| a == "South") {
        Some(ViewerAction::EnterFullscreen)
    } else {
        None
    }
}

impl Viewer {
    pub fn controller_hint(&self) -> &'static str {
        let seekable = self
            .snapshot
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .duration
            > 0.0;
        match (self.fullscreen, seekable) {
            (true, true) => "←→: seek   {North}: leave fullscreen",
            (true, false) => "{North}: leave fullscreen",
            (false, true) => "←→: seek   {South}: fullscreen   {North}: close",
            (false, false) => "{South}: fullscreen   {North}: close",
        }
    }

    pub fn open(path: PathBuf, video: bool, ctx: &egui::Context) -> Self {
        let title = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let (tx, rx) = mpsc::channel();
        let snapshot = Arc::new(Mutex::new(Snapshot::default()));
        let worker = Arc::clone(&snapshot);
        let repaint = ctx.clone();
        let worker_thread = std::thread::spawn(move || {
            let result = if video {
                #[cfg(feature = "video-static")]
                {
                    play_video(&path, rx, &worker, &repaint)
                }
                #[cfg(not(feature = "video-static"))]
                {
                    let _ = rx;
                    Err("Video playback requires the video-static build feature.".to_owned())
                }
            } else {
                load_image(&path, &worker)
            };
            if let Err(error) = result {
                worker.lock().unwrap_or_else(|e| e.into_inner()).error = Some(error);
            }
            repaint.request_repaint();
        });
        Self {
            title,
            fullscreen: false,
            previous_fullscreen: None,
            context: ctx.clone(),
            scrub_position: None,
            command: tx,
            snapshot,
            texture: None,
            worker: Some(worker_thread),
        }
    }
    fn toggle_fullscreen(&mut self) {
        if self.fullscreen {
            if let Some(previous) = self.previous_fullscreen.take() {
                self.context
                    .send_viewport_cmd(egui::ViewportCommand::Fullscreen(previous));
            }
            self.fullscreen = false;
        } else {
            self.previous_fullscreen = Some(
                self.context
                    .input(|i| i.viewport().fullscreen.unwrap_or(false)),
            );
            self.context
                .send_viewport_cmd(egui::ViewportCommand::Fullscreen(true));
            self.fullscreen = true;
        }
    }
    /// The top button or Escape will first leave fullscreen; in windowed mode they close playback.
    pub fn show(&mut self, ctx: &egui::Context, actions: &[String]) -> bool {
        let mut toggle_fullscreen = match viewer_action(
            self.fullscreen,
            actions,
            ctx.input(|i| i.key_pressed(egui::Key::Escape)),
        ) {
            Some(ViewerAction::Close) => return false,
            Some(ViewerAction::LeaveFullscreen) => {
                self.toggle_fullscreen();
                return true;
            }
            Some(ViewerAction::EnterFullscreen) => true,
            None => false,
        };
        let (image, dimensions, duration, mut position, ready, error) = {
            let mut state = self.snapshot.lock().unwrap_or_else(|e| e.into_inner());
            (
                state.image.take(),
                state.dimensions,
                state.duration,
                state.position,
                state.ready,
                state.error.clone(),
            )
        };
        if let Some(image) = image {
            if let Some(texture) = &mut self.texture {
                texture.set(image, egui::TextureOptions::LINEAR);
            } else {
                self.texture = Some(ctx.load_texture(
                    "capture-player-frame",
                    image,
                    egui::TextureOptions::LINEAR,
                ));
            }
        }
        if let Some(scrub) = self.scrub_position {
            position = scrub;
        }
        let bounds = ctx
            .screen_rect()
            .shrink(if self.fullscreen { 0.0 } else { 12.0 });
        let native = Vec2::new(dimensions[0].max(1) as f32, dimensions[1].max(1) as f32);
        let fit = ((bounds.width() - 24.0) / native.x)
            .min((bounds.height() - 110.0) / native.y)
            .max(0.01);
        let scale = if self.fullscreen { fit } else { fit.min(1.0) };
        let size = native * scale;
        let mut open = true;
        let mut close = false;
        let mut seek = None;
        if duration > 0.0 {
            for action in actions {
                match action.as_str() {
                    "DPadLeft" | "LeftStickLeft" => seek = Some((position - 5.0).max(0.0)),
                    "DPadRight" | "LeftStickRight" => seek = Some((position + 5.0).min(duration)),
                    _ => {}
                }
            }
        }
        let window = egui::Window::new(&self.title)
            .id(egui::Id::new("integrated_capture_viewer"))
            .open(&mut open)
            .title_bar(!self.fullscreen)
            .constrain_to(bounds)
            .collapsible(false)
            .fixed_size(if self.fullscreen {
                Vec2::new(
                    (bounds.width() - 16.0).max(1.0),
                    (bounds.height() - 16.0).max(1.0),
                )
            } else {
                Vec2::new(
                    size.x.max(200.0).min((bounds.width() - 24.0).max(1.0)),
                    size.y + 76.0,
                )
            });
        let window = if self.fullscreen {
            window
                .fixed_pos(bounds.min)
                .frame(egui::Frame::none().fill(egui::Color32::BLACK))
        } else {
            window.anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
        };
        window.show(ctx, |ui| {
            if let Some(texture) = &self.texture {
                ui.vertical_centered(|ui| {
                    if ui
                        .image((texture.id(), size))
                        .interact(egui::Sense::click())
                        .double_clicked()
                    {
                        toggle_fullscreen = true;
                    }
                });
            } else if error.is_none() && !ready {
                ui.spinner();
                ui.label("Opening capture…");
            }
            if let Some(error) = error {
                ui.colored_label(egui::Color32::LIGHT_RED, error);
            }
            if duration > 0.0 {
                // Slider rounding/clamping is not a user seek. Retain the
                // drag value instead of replacing it with playback updates,
                // then submit a single seek on release (also outside the bar).
                let width = ui.available_width();
                ui.spacing_mut().slider_width = width;
                let response = ui.add_sized(
                    [width, 20.0],
                    egui::Slider::new(&mut position, 0.0..=duration).show_value(false),
                );
                let keyboard_edit = response.has_focus()
                    && ui.input(|i| {
                        [
                            egui::Key::ArrowLeft,
                            egui::Key::ArrowRight,
                            egui::Key::Home,
                            egui::Key::End,
                        ]
                        .iter()
                        .any(|key| i.key_pressed(*key))
                    });
                if let Some(target) = scrub_target(
                    &mut self.scrub_position,
                    position,
                    response.is_pointer_button_down_on() || response.dragged(),
                    response.changed() && (response.clicked() || keyboard_edit),
                ) {
                    seek = Some(target);
                }
                ui.label(format!(
                    "{} / {}",
                    time_label(position),
                    time_label(duration)
                ));
            }
            ui.horizontal(|ui| {
                toggle_fullscreen |= crate::controller_ui::button(
                    ui,
                    if self.fullscreen {
                        "Windowed"
                    } else {
                        "Full screen"
                    },
                )
                .clicked();
                close = crate::controller_ui::button(
                    ui,
                    if self.fullscreen {
                        "Close viewer".to_owned()
                    } else {
                        crate::controller_labels::text(ctx, "Close ({North})")
                    },
                )
                .clicked();
            });
        });
        if toggle_fullscreen {
            self.toggle_fullscreen();
        }
        if let Some(seconds) = seek {
            let _ = self.command.send(Command::Seek(seconds));
        }
        if !ready || (duration > 0.0 && position < duration) {
            ctx.request_repaint_after(Duration::from_millis(16));
        }
        open && !close
    }
}
impl Drop for Viewer {
    fn drop(&mut self) {
        let _ = self.command.send(Command::Stop);
        if let Some(previous) = self.previous_fullscreen.take() {
            self.context
                .send_viewport_cmd(egui::ViewportCommand::Fullscreen(previous));
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
fn time_label(seconds: f64) -> String {
    let seconds = seconds.max(0.0) as u64;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}
fn load_image(path: &std::path::Path, slot: &Mutex<Snapshot>) -> Result<(), String> {
    let image = image::ImageReader::open(path)
        .map_err(|e| e.to_string())?
        .decode()
        .map_err(|e| e.to_string())?
        .into_rgba8();
    let dimensions = [image.width() as usize, image.height() as usize];
    let mut state = slot.lock().unwrap_or_else(|e| e.into_inner());
    state.image = Some(ColorImage::from_rgba_unmultiplied(
        dimensions,
        image.as_raw(),
    ));
    state.dimensions = dimensions;
    state.ready = true;
    Ok(())
}

#[cfg(feature = "video-static")]
fn play_video(
    path: &std::path::Path,
    commands: mpsc::Receiver<Command>,
    slot: &Mutex<Snapshot>,
    ctx: &egui::Context,
) -> Result<(), String> {
    use pocket_core::winceapi::media_static::Decoder;
    use std::time::Instant;
    let mut video = Decoder::open_rgba(path)?.ok_or("No video stream")?;
    let (duration, width, height, _, _) = video.info();
    if width == 0 || height == 0 {
        return Err("Invalid video dimensions".into());
    }
    let mut audio = Decoder::open(path, false, 0, 0)?;
    // SDL is already bundled for controllers. AudioQueue copies PCM and remains
    // on this worker; no host executable, file association or child process.
    // The controller worker owns Rust-SDL3's main-thread context. Initialize
    // only SDL's independent audio subsystem here, with balanced C refcounts.
    let queue = if audio.is_some() {
        Some(AudioOutput::open()?)
    } else {
        None
    };
    let mut offset = 0.0;
    let mut frame = video.next()?;
    let mut anchor = Instant::now();
    let mut video_end = frame.is_none();
    let mut audio_end = audio.is_none();
    let mut audio_trim = 0.0;
    let mut seeking = false;
    let mut pending_command = None;
    {
        let mut state = slot.lock().unwrap_or_else(|e| e.into_inner());
        state.dimensions = [width as usize, height as usize];
        state.duration = duration;
        state.ready = true;
    }
    loop {
        let mut target = None;
        loop {
            match pending_command
                .take()
                .map(Ok)
                .unwrap_or_else(|| commands.try_recv())
            {
                Ok(Command::Stop) | Err(mpsc::TryRecvError::Disconnected) => return Ok(()),
                Ok(Command::Seek(seconds)) => target = Some(seconds.clamp(0.0, duration.max(0.0))),
                Err(mpsc::TryRecvError::Empty) => break,
            }
        }
        if let Some(target) = target {
            if let Some(queue) = &queue {
                queue.pause();
                queue.clear();
            }
            video.seek(target)?;
            if let Some(audio) = &mut audio {
                audio.seek(target)?;
            }
            offset = target;
            audio_trim = target;
            anchor = Instant::now();
            seeking = true;
            slot.lock().unwrap_or_else(|e| e.into_inner()).position = target;
            ctx.request_repaint();
            frame = video.next()?;
            video_end = frame.is_none();
            audio_end = audio.is_none();
        }
        // Bound seek preroll per iteration so a new drag/close cancels promptly.
        if seeking {
            for _ in 0..32 {
                if frame.as_ref().is_none_or(|(_, time)| *time >= offset) {
                    seeking = false;
                    break;
                }
                let next = video.next()?;
                if next.is_none() {
                    seeking = false;
                    video_end = true;
                    break;
                }
                frame = next;
            }
            if seeking {
                continue;
            }
            anchor = Instant::now();
        }
        // Keep only ~200ms PCM queued: bounded memory and immediate seek/close.
        if let (Some(decoder), Some(queue)) = (&mut audio, &queue) {
            for _ in 0..64 {
                if audio_end || queue.size() >= 35280 {
                    break;
                }
                match decoder.next()? {
                    Some((bytes, pts)) => {
                        let skip = (((audio_trim - pts).max(0.0) * 44100.0).ceil() as usize)
                            .saturating_mul(4)
                            .min(bytes.len());
                        let samples: Vec<i16> = bytes[skip..]
                            .chunks_exact(2)
                            .map(|s| i16::from_le_bytes([s[0], s[1]]))
                            .collect();
                        if !samples.is_empty() {
                            queue.queue_audio(&samples)?;
                        }
                    }
                    None => audio_end = true,
                }
            }
            queue.resume();
        }
        let position = offset + anchor.elapsed().as_secs_f64();
        // Decode on the worker and retain only the newest due frame if late.
        let mut due = None;
        for _ in 0..16 {
            if frame.as_ref().is_none_or(|(_, pts)| *pts > position) {
                break;
            }
            due = frame.take();
            frame = video.next()?;
            if frame.is_none() {
                video_end = true;
                break;
            }
        }
        let updated = due.is_some();
        // Convert before acquiring the shared slot. At X4, doing per-pixel work
        // under this mutex blocks UI progress and texture presentation.
        let image = if let Some((pixels, _)) = due {
            let dimensions = [width as usize, height as usize];
            if pixels.len() != dimensions[0] * dimensions[1] * 4 {
                return Err("Invalid decoded video frame".into());
            }
            Some(ColorImage::from_rgba_unmultiplied(dimensions, &pixels))
        } else {
            None
        };
        {
            let mut state = slot.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(image) = image {
                state.image = Some(image);
            }
            state.position = if duration > 0.0 {
                position.min(duration)
            } else {
                position
            };
        }
        if updated {
            ctx.request_repaint();
        }
        // At EOF retain the last image, but continue accepting seek/B/Close.
        if video_end && frame.is_none() && audio_end && queue.as_ref().is_none_or(|q| q.size() == 0)
        {
            if duration > 0.0 {
                slot.lock().unwrap_or_else(|e| e.into_inner()).position = duration;
            }
        }
        // Wait for the next timestamp, not an extra fixed sleep after decode.
        // A late frame gets no additional delay; commands interrupt the wait.
        let wait = playback_wait(
            frame.as_ref().map(|(_, pts)| *pts),
            offset + anchor.elapsed().as_secs_f64(),
        );
        match commands.recv_timeout(wait) {
            Ok(Command::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
            Ok(command) => pending_command = Some(command),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
}

#[cfg(any(feature = "video-static", test))]
fn playback_wait(next_pts: Option<f64>, position: f64) -> Duration {
    let remaining = next_pts
        .filter(|pts| pts.is_finite())
        .map_or(0.02, |pts| (pts - position).clamp(0.0, 0.02));
    Duration::from_secs_f64(remaining)
}

#[cfg(feature = "video-static")]
struct AudioOutput {
    stream: std::ptr::NonNull<sdl3::sys::audio::SDL_AudioStream>,
}
#[cfg(feature = "video-static")]
impl AudioOutput {
    fn open() -> Result<Self, String> {
        // SDL audio may be initialized from this worker; do not try to acquire
        // a second Rust-SDL main-thread context on the playback thread.
        if !unsafe { sdl3::sys::init::SDL_InitSubSystem(sdl3::sys::init::SDL_INIT_AUDIO) } {
            return Err(sdl3::get_error().to_string());
        }
        let desired = sdl3::sys::audio::SDL_AudioSpec {
            freq: 44100,
            format: sdl3::sys::audio::SDL_AUDIO_S16,
            channels: 2,
        };
        // This worker owns the stream and its device. SDL converts the queued
        // signed-16 stereo source to the hardware format without changing our
        // source-byte queue accounting. A new device stream starts paused.
        let stream = unsafe {
            sdl3::sys::audio::SDL_OpenAudioDeviceStream(
                sdl3::sys::audio::SDL_AUDIO_DEVICE_DEFAULT_PLAYBACK,
                &desired,
                None,
                std::ptr::null_mut(),
            )
        };
        let Some(stream) = std::ptr::NonNull::new(stream) else {
            let error = sdl3::get_error().to_string();
            unsafe {
                sdl3::sys::init::SDL_QuitSubSystem(sdl3::sys::init::SDL_INIT_AUDIO);
            }
            return Err(error);
        };
        Ok(Self { stream })
    }
    fn pause(&self) {
        unsafe {
            sdl3::sys::audio::SDL_PauseAudioStreamDevice(self.stream.as_ptr());
        }
    }
    fn resume(&self) {
        unsafe {
            sdl3::sys::audio::SDL_ResumeAudioStreamDevice(self.stream.as_ptr());
        }
    }
    fn clear(&self) {
        unsafe {
            sdl3::sys::audio::SDL_ClearAudioStream(self.stream.as_ptr());
        }
    }
    fn size(&self) -> u32 {
        unsafe { sdl3::sys::audio::SDL_GetAudioStreamQueued(self.stream.as_ptr()).max(0) as u32 }
    }
    fn queue_audio(&self, samples: &[i16]) -> Result<(), String> {
        let length = samples
            .len()
            .checked_mul(2)
            .and_then(|v| i32::try_from(v).ok())
            .ok_or("Audio block too large")?;
        if unsafe {
            sdl3::sys::audio::SDL_PutAudioStreamData(
                self.stream.as_ptr(),
                samples.as_ptr().cast(),
                length,
            )
        } {
            Ok(())
        } else {
            Err(sdl3::get_error().to_string())
        }
    }
}
#[cfg(feature = "video-static")]
impl Drop for AudioOutput {
    fn drop(&mut self) {
        unsafe {
            sdl3::sys::audio::SDL_DestroyAudioStream(self.stream.as_ptr());
            sdl3::sys::init::SDL_QuitSubSystem(sdl3::sys::init::SDL_INIT_AUDIO);
        }
    }
}

// Playback progress and slider rounding must never be sent back as seeks.
// During a drag the UI retains its own value; release submits exactly once.
fn scrub_target(state: &mut Option<f64>, value: f64, held: bool, user_edit: bool) -> Option<f64> {
    if held {
        *state = Some(value);
        None
    } else if let Some(target) = state.take() {
        Some(target)
    } else if user_edit {
        Some(value)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::{playback_wait, scrub_target, viewer_action, ViewerAction};
    #[test]
    fn only_back_leaves_fullscreen_and_never_closes_two_levels() {
        let activate = ["South".to_owned()];
        let back = ["North".to_owned()];
        assert_eq!(
            viewer_action(false, &activate, false),
            Some(ViewerAction::EnterFullscreen)
        );
        assert_eq!(viewer_action(true, &activate, false), None);
        assert_eq!(
            viewer_action(true, &back, false),
            Some(ViewerAction::LeaveFullscreen)
        );
        assert_eq!(
            viewer_action(false, &back, false),
            Some(ViewerAction::Close)
        );
        assert_eq!(
            viewer_action(true, &activate, true),
            Some(ViewerAction::LeaveFullscreen)
        );
    }

    use std::time::Duration;
    #[test]
    fn playback_wait_uses_pts_and_never_sleeps_when_late() {
        assert_eq!(playback_wait(Some(1.0), 1.1), Duration::ZERO);
        assert_eq!(playback_wait(Some(1.0), 1.0), Duration::ZERO);
        assert_eq!(playback_wait(Some(0.016), 0.012), Duration::from_millis(4));
        assert_eq!(playback_wait(Some(10.0), 1.0), Duration::from_millis(20));
        assert_eq!(playback_wait(None, 1.0), Duration::from_millis(20));
    }
    #[test]
    fn playback_updates_never_seek_and_drag_seeks_once_on_release() {
        let mut state = None;
        for value in [0.01, 0.1234, 10.5678] {
            assert_eq!(scrub_target(&mut state, value, false, false), None);
        }
        for value in [5.0, 10.0, 25.0] {
            assert_eq!(scrub_target(&mut state, value, true, true), None);
        }
        assert_eq!(scrub_target(&mut state, 25.0, false, false), Some(25.0));
        assert_eq!(scrub_target(&mut state, 25.016, false, false), None);
        assert_eq!(scrub_target(&mut state, 40.0, false, true), Some(40.0));
    }
}
