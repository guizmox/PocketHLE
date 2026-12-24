//! Display-resolution MJPEG/PCM capture. Encoding and disk I/O never run in GL/audio callbacks.
use eframe::egui;
use pocket_core::kernel::{audio::OutputRecording, InputEvent};
use std::{
    collections::VecDeque,
    fs::File,
    io::{self, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        mpsc::{self, Receiver, SyncSender},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
const RATE: u64 = 48_000;
/// Existing quality values keep their original 30 FPS behavior.
pub const PRESETS: [(&str, &str); 6] = [
    ("low", "Low — 30 FPS"),
    ("medium", "Medium — 30 FPS"),
    ("high", "High — 30 FPS"),
    ("low_60", "Low — 60 FPS"),
    ("medium_60", "Medium — 60 FPS"),
    ("high_60", "High — 60 FPS"),
];
fn preset(value: &str) -> (u8, u32) {
    match value {
        "low" => (50, 30),
        "high" => (92, 30),
        "low_60" => (50, 60),
        "medium_60" => (75, 60),
        "high_60" => (92, 60),
        _ => (75, 30),
    }
}
/// Quantize to the nearest output slot. A strict "after deadline" gate drops
/// near-60Hz paints that arrive just before a deadline due to sub-ms jitter.
fn capture_slot(epoch: Instant, at: Instant, fps: u32) -> u64 {
    ((at.saturating_duration_since(epoch).as_nanos() * u128::from(fps) + 500_000_000)
        / 1_000_000_000) as u64
}
#[derive(Default)]
pub struct Recording {
    session: Option<Session>,
    worker: Option<std::thread::JoinHandle<()>>,
    result: Option<Receiver<Result<Vec<PathBuf>, String>>>,
    held_keys: Vec<u16>,
    touch_steering_enabled: bool,
    gizmondo: bool,
    steering_axes: (i16, i16),
    pub label: Option<(String, Instant)>,
    pub direction: Option<(u16, Instant)>,
    pub lookup: Option<(String, Instant)>,
    pub point: Option<((u16, u16), Instant)>,
}
struct Session {
    tx: SyncSender<Frame>,
    audio: Arc<OutputRecording>,
    stop: Arc<Mutex<Option<Instant>>>,
    epoch: Instant,
    last_slot: Option<u64>,
    fps: u32,
}
struct Frame {
    at: Instant,
    pixels: image::RgbaImage,
    overlay: Overlay,
}
#[derive(Default)]
struct Overlay {
    direction: Option<u16>,
    steering: Option<(f32, f32)>,
    button: Option<String>,
    lookup: Option<String>,
    point: Option<(f32, f32)>,
}
pub type SharedRecording = Arc<Mutex<Recording>>;
impl Recording {
    pub fn active(&self) -> bool {
        self.session.is_some()
    }
    pub fn busy(&self) -> bool {
        self.result.is_some()
    }
    pub fn start(
        &mut self,
        path: PathBuf,
        quality: &str,
        compressed: bool,
    ) -> Result<Arc<OutputRecording>, String> {
        if self.busy() {
            return Err("A recording is still being saved".into());
        }
        if compressed && !pocket_core::winceapi::recording_encoder::available() {
            return Err("MP4 requires FFmpeg with H.264/AAC encoders and MP4 muxer enabled. Choose AVI or rebuild FFmpeg with --enable-libopenh264 --enable-encoder=libopenh264,aac --enable-muxer=mp4".into());
        }
        let (quality, fps) = preset(quality);
        let (tx, rx) = mpsc::sync_channel(3);
        let (done, ready) = mpsc::channel();
        let audio = Arc::new(OutputRecording::default());
        let worker_audio = audio.clone();
        let stop = Arc::new(Mutex::new(None));
        let worker_stop = stop.clone();
        let start = Instant::now();
        let worker = std::thread::Builder::new()
            .name("video-recorder".into())
            .spawn(move || {
                let result = encode(
                    rx,
                    worker_audio,
                    worker_stop,
                    path,
                    quality,
                    start,
                    compressed,
                    fps,
                )
                .map_err(|e| e.to_string());
                let _ = done.send(result);
            })
            .map_err(|e| e.to_string())?;
        self.worker = Some(worker);
        self.session = Some(Session {
            tx,
            audio: audio.clone(),
            stop,
            epoch: start,
            last_slot: None,
            fps,
        });
        self.result = Some(ready);
        self.held_keys.clear();
        self.steering_axes = (0, 0);
        self.label = None;
        self.direction = None;
        self.lookup = None;
        self.point = None;
        Ok(audio)
    }
    pub fn finish_and_wait(&mut self) {
        self.stop();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
    pub fn stop(&mut self) {
        if let Some(s) = self.session.take() {
            *s.stop.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
            s.audio
                .stopped
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }
    pub fn poll(&mut self) -> Option<Result<Vec<PathBuf>, String>> {
        let result = self.result.as_ref()?.try_recv();
        match result {
            Ok(r) => {
                self.stop();
                self.result = None;
                if let Some(worker) = self.worker.take() {
                    let _ = worker.join();
                }
                Some(r)
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.stop();
                self.result = None;
                Some(Err("Video encoder stopped unexpectedly".into()))
            }
            _ => None,
        }
    }
    pub fn set_gizmondo(&mut self, enabled: bool) {
        if self.gizmondo != enabled {
            self.gizmondo = enabled;
            self.refresh_keys(Instant::now());
        }
    }
    pub fn set_touch_steering_enabled(&mut self, enabled: bool) {
        self.touch_steering_enabled = enabled;
        if !enabled {
            self.steering_axes = (0, 0);
        }
    }
    pub fn observe(&mut self, event: InputEvent) {
        if !self.active() {
            return;
        }
        let now = Instant::now();
        match event {
            InputEvent::KeyDown { vk } => {
                // Repeated KeyDown must not change the priority of held keys.
                if !self.held_keys.contains(&vk) {
                    self.held_keys.push(vk);
                }
                self.refresh_keys(now);
            }
            InputEvent::KeyUp { vk } => {
                self.held_keys.retain(|key| *key != vk);
                self.refresh_keys(now);
            }
            InputEvent::TouchSteeringPosition { x, y } => self.steering_axes = (x, y),
            InputEvent::StylusAim { x, y } => self.aim(i32::from(x), i32::from(y)),
            InputEvent::PointerDown { x, y } => {
                self.point = Some(((x, y), now));
            }
            InputEvent::PointerMove { x, y } if self.point.is_some() => {
                self.point = Some(((x, y), now));
            }
            InputEvent::PointerUp { .. } => {
                self.point = None;
            }
            _ => {}
        }
    }
    fn refresh_keys(&mut self, now: Instant) {
        self.direction = self
            .held_keys
            .iter()
            .rev()
            .copied()
            .find(|vk| (0x25..=0x28).contains(vk))
            .map(|vk| (vk, now));
        self.label = self
            .held_keys
            .iter()
            .rev()
            .copied()
            .find(|vk| !(0x25..=0x28).contains(vk))
            .map(|vk| (key_label(vk, self.gizmondo), now));
    }
    pub fn aim(&mut self, x: i32, y: i32) {
        if !self.active() {
            return;
        }
        if x == 0 && y == 0 {
            self.lookup = None;
            return;
        }
        let mut words = vec!["lookup"];
        if x < 0 {
            words.push("left")
        }
        if x > 0 {
            words.push("right")
        }
        if y < 0 {
            words.push("up")
        }
        if y > 0 {
            words.push("down")
        }
        self.lookup = Some((words.join(" "), Instant::now()));
    }
    // Inputs have already been mapped into guest coordinates by the frontend.
    // Rotate back into displayed coordinates for recorded input markers only.
    fn screen_direction(vk: u16, turns: u8) -> u16 {
        let directions = [0x26, 0x27, 0x28, 0x25];
        directions
            .iter()
            .position(|key| *key == vk)
            .map(|i| directions[(i + usize::from(turns % 4)) % 4])
            .unwrap_or(vk)
    }
    fn screen_lookup(text: &str, turns: u8) -> String {
        text.split_whitespace()
            .map(|word| {
                let vk = match word {
                    "up" => 0x26,
                    "right" => 0x27,
                    "down" => 0x28,
                    "left" => 0x25,
                    _ => return word,
                };
                match Self::screen_direction(vk, turns) {
                    0x26 => "up",
                    0x27 => "right",
                    0x28 => "down",
                    _ => "left",
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    }
    fn steering_direction(&self, turns: u8) -> Option<(f32, f32)> {
        if !self.touch_steering_enabled {
            return None;
        }
        let axis = |value: i16| {
            let value = f32::from(value).clamp(-1000.0, 1000.0);
            value.signum() * ((value.abs() - 180.0) / 820.0).clamp(0.0, 1.0)
        };
        // Analog values already use displayed coordinates; do not rotate twice.
        let (mut x, mut y) = (axis(self.steering_axes.0), axis(self.steering_axes.1));
        let mut horizontal = false;
        let mut vertical = false;
        for vk in self.held_keys.iter().rev() {
            match Self::screen_direction(*vk, turns) {
                0x25 if !horizontal => {
                    x = -1.0;
                    horizontal = true;
                }
                0x27 if !horizontal => {
                    x = 1.0;
                    horizontal = true;
                }
                0x26 if !vertical => {
                    y = -1.0;
                    vertical = true;
                }
                0x28 if !vertical => {
                    y = 1.0;
                    vertical = true;
                }
                _ => {}
            }
        }
        (x != 0.0 || y != 0.0).then_some((x, y))
    }
    fn overlay(&self, size: (u32, u32), turns: u8) -> Overlay {
        let point = self.point.map(|((x, y), _)| {
            let (u, v) = (
                f32::from(x) / size.0.max(1) as f32,
                f32::from(y) / size.1.max(1) as f32,
            );
            match turns % 4 {
                1 => (1.0 - v, u),
                2 => (1.0 - u, 1.0 - v),
                3 => (v, 1.0 - u),
                _ => (u, v),
            }
        });
        Overlay {
            steering: self.steering_direction(turns),
            direction: if self.touch_steering_enabled {
                None
            } else {
                self.direction
                    .map(|(v, _)| Self::screen_direction(v, turns))
            },
            button: self.label.as_ref().map(|(v, _)| v.clone()),
            lookup: self
                .lookup
                .as_ref()
                .map(|(v, _)| Self::screen_lookup(v, turns)),
            point,
        }
    }
}
impl Drop for Recording {
    fn drop(&mut self) {
        self.finish_and_wait();
    }
}
fn key_label(vk: u16, gizmondo: bool) -> String {
    if gizmondo {
        let label = match vk {
            0x0d => Some("PLAY"),
            0x11 => Some("STOP"),
            0x10 => Some("REW"),
            0x20 => Some("FWD"),
            0x09 => Some("L"),
            0x1b => Some("R"),
            0x70 => Some("HOME"),
            0x71 => Some("VOL"),
            0x72 => Some("BRIGHTNESS"),
            0x73 => Some("GEOFENCE"),
            0x7a => Some("POWER"), // Piano 5 is VK_F11, not F5.
            _ => None,
        };
        if let Some(label) = label {
            return label.into();
        }
    }
    match vk {
        0x0d => "ACT".into(),
        0x1b => "Esc".into(),
        9 => "Tab".into(),
        0x20 => "B".into(),
        0x11 => "A".into(),
        0x10 => "C".into(),
        0x25 => "Left".into(),
        0x26 => "Up".into(),
        0x27 => "Right".into(),
        0x28 => "Down".into(),
        0xc1..=0xc4 => format!("P{}", vk - 0xc0),
        0x30..=0x5a => char::from_u32(vk as u32).unwrap().to_string(),
        _ => format!("Key {vk:02X}"),
    }
}
/// Ordered after the filter and egui input markers, before surrounding launcher UI.
pub fn capture(
    gl: &eframe::glow::Context,
    info: egui::PaintCallbackInfo,
    state: &SharedRecording,
    size: (u32, u32),
    turns: u8,
) {
    let now = Instant::now();
    let mut r = state.lock().unwrap_or_else(|e| e.into_inner());
    let overlay = r.overlay(size, turns);
    let Some(s) = r.session.as_mut() else {
        return;
    };
    let slot = capture_slot(s.epoch, now, s.fps);
    if s.last_slot.is_some_and(|last| slot <= last) {
        return;
    }
    s.last_slot = Some(slot);
    match crate::screenshot::read_game_pixels(gl, info) {
        Ok(pixels) => {
            let _ = s.tx.try_send(Frame {
                at: now,
                pixels,
                overlay,
            });
        }
        Err(_) => {
            r.stop();
        }
    }
}
fn blend(im: &mut image::RgbaImage, x: i32, y: i32, color: [u8; 3], alpha: u32) {
    if x < 0 || y < 0 || x >= im.width() as i32 || y >= im.height() as i32 {
        return;
    }
    let p = im.get_pixel_mut(x as u32, y as u32);
    for c in 0..3 {
        p[c] = ((u32::from(p[c]) * (255 - alpha) + u32::from(color[c]) * alpha) / 255) as u8;
    }
}
fn circle(im: &mut image::RgbaImage, x: i32, y: i32, r: i32) {
    for dy in -r..=r {
        for dx in -r..=r {
            let d = dx * dx + dy * dy;
            if d <= r * r {
                if d >= (r - 2) * (r - 2) {
                    blend(im, x + dx, y + dy, [90, 195, 255], 210)
                } else {
                    blend(im, x + dx, y + dy, [8, 18, 32], 145)
                }
            }
        }
    }
}
// Longer console function names keep their full label instead of being truncated.
fn label_marker(im: &mut image::RgbaImage, x: i32, y: i32, half: i32, r: i32) {
    let straight = (half - r).max(0);
    for dy in -r..=r {
        for dx in -half..=half {
            let edge = (dx.abs() - straight).max(0);
            let distance = edge * edge + dy * dy;
            if distance <= r * r {
                if distance >= (r - 2) * (r - 2) {
                    blend(im, x + dx, y + dy, [90, 195, 255], 210);
                } else {
                    blend(im, x + dx, y + dy, [8, 18, 32], 145);
                }
            }
        }
    }
}
fn line(im: &mut image::RgbaImage, a: (i32, i32), b: (i32, i32)) {
    let n = (b.0 - a.0).abs().max((b.1 - a.1).abs()).max(1);
    for i in 0..=n {
        blend(
            im,
            a.0 + (b.0 - a.0) * i / n,
            a.1 + (b.1 - a.1) * i / n,
            [255; 3],
            235,
        );
    }
}
fn draw_overlay(im: &mut image::RgbaImage, o: &Overlay) {
    let scale = (im.width().min(im.height()) / 480).clamp(1, 2) as i32;
    let r = 14 * scale;
    let y = im.height() as i32 - r - 5 * scale;
    let x = r + 5 * scale;
    let arrow = o
        .steering
        .map(|(dx, dy)| ((dx * 7.0).round() as i32, (dy * 7.0).round() as i32))
        .or_else(|| {
            o.direction.map(|vk| match vk {
                0x25 => (-5, 0),
                0x26 => (0, -5),
                0x27 => (5, 0),
                _ => (0, 5),
            })
        });
    if let Some((dx, dy)) = arrow {
        circle(im, x, y, r);
        let (dx, dy) = (dx * scale, dy * scale);
        line(im, (x - dx, y - dy), (x + dx, y + dy));
        let tip = (x + dx, y + dy);
        line(im, tip, (x - dy / 2, y + dx / 2));
        line(im, tip, (x + dy / 2, y - dx / 2));
    }
    if let Some(text) = &o.button {
        let label: String = text.chars().take(10).collect();
        let w = (label.len() as u32 * 6).max(1);
        let half = ((w as i32 * scale + 8 * scale) / 2).max(r);
        let x = x + r + 5 * scale + half;
        label_marker(im, x, y, half, r);
        let mut bitmap = pocket_core::kernel::gdi::Bitmap::new(w, 8);
        pocket_core::kernel::font::draw_str(
            &mut pocket_core::kernel::gdi::Surface::Bitmap(&mut bitmap),
            0,
            0,
            &label,
            0xffff,
        );
        for yy in 0..8i32 {
            for xx in 0..w as i32 {
                let p = ((yy as u32 * w + xx as u32) * 2) as usize;
                if bitmap.pixels[p] != 0 || bitmap.pixels[p + 1] != 0 {
                    for sy in 0..scale {
                        for sx in 0..scale {
                            blend(
                                im,
                                x - w as i32 * scale / 2 + xx * scale + sx,
                                y - 4 * scale + yy * scale + sy,
                                [255; 3],
                                235,
                            );
                        }
                    }
                }
            }
        }
    }
    if let Some(text) = &o.lookup {
        let x = im.width() as i32 - r - 5 * scale;
        circle(im, x, y, r);
        let dx = if text.contains("left") {
            -5
        } else if text.contains("right") {
            5
        } else {
            0
        };
        let dy = if text.contains("up") {
            -5
        } else if text.contains("down") {
            5
        } else {
            0
        };
        line(im, (x, y), (x + dx * scale, y + dy * scale));
        circle(im, x + dx * scale, y + dy * scale, 3 * scale);
    }
    if let Some((u, v)) = o.point {
        let (x, y) = (
            (u * im.width() as f32) as i32,
            (v * im.height() as f32) as i32,
        );
        for dy in -5 * scale..=5 * scale {
            for dx in -5 * scale..=5 * scale {
                if dx * dx + dy * dy <= 25 * scale * scale {
                    blend(im, x + dx, y + dy, [255, 35, 35], 220);
                }
            }
        }
    }
}

// A process and its children may each own a host stream. Their callbacks
// overlap in time, so concatenating them inserts silence and stretches audio.
struct AudioTimeline {
    audio_per_frame: usize,
    tracks: std::collections::BTreeMap<usize, AudioTrack>,
}
#[derive(Default)]
struct AudioTrack {
    chunks: VecDeque<(u64, Vec<[i16; 2]>)>,
    next: Option<u64>,
    rate: u32,
    remainder: u64,
    last: Option<Instant>,
}
impl AudioTimeline {
    fn new(fps: u32) -> Self {
        Self {
            audio_per_frame: (RATE / u64::from(fps)) as usize,
            tracks: Default::default(),
        }
    }
    fn collect(&mut self, audio: &OutputRecording, epoch: Instant) -> io::Result<()> {
        if audio.overflow.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(io::Error::other(
                "Audio recorder could not keep up; recording stopped",
            ));
        }
        for chunk in audio.drain() {
            self.append(chunk, epoch);
        }
        Ok(())
    }

    fn append(&mut self, chunk: pocket_core::kernel::audio::MixedAudio, epoch: Instant) {
        let track = self.tracks.entry(chunk.source).or_default();
        let channels = chunk.channels.max(1) as usize;
        let frames = chunk.samples.len() / channels;
        if frames == 0 || chunk.rate == 0 {
            return;
        }
        if track.rate != chunk.rate
            || track.last.is_some_and(|last| {
                chunk.at.saturating_duration_since(last) > Duration::from_millis(250)
            })
        {
            track.next = None;
            track.remainder = 0;
        }
        track.rate = chunk.rate;
        track.last = Some(chunk.at);
        let start = track.next.unwrap_or_else(|| {
            (chunk.at.saturating_duration_since(epoch).as_secs_f64() * RATE as f64) as u64
        });
        let count = (frames as u64 * RATE + track.remainder) / chunk.rate as u64;
        track.remainder = (frames as u64 * RATE + track.remainder) % chunk.rate as u64;
        let mut samples = Vec::with_capacity(count as usize);
        for i in 0..count {
            let p = (i as f64 * frames as f64 / count.max(1) as f64).min((frames - 1) as f64);
            let j = p as usize;
            let k = (j + 1).min(frames - 1);
            let t = (p - j as f64) as f32;
            let mut pair = [0; 2];
            for c in 0..2 {
                let c = c.min(channels - 1);
                let v = chunk.samples[j * channels + c] * (1.0 - t)
                    + chunk.samples[k * channels + c] * t;
                pair[c.min(1)] = (v.clamp(-1.0, 1.0) * 32767.0).round() as i16;
            }
            if channels == 1 {
                pair[1] = pair[0];
            }
            samples.push(pair);
        }
        track.next = Some(start + count);
        track.chunks.push_back((start, samples));
    }
    fn ready_frame(
        &mut self,
        audio: &OutputRecording,
        epoch: Instant,
        start: u64,
    ) -> io::Result<Vec<u8>> {
        let end = start + self.audio_per_frame as u64;
        let deadline =
            epoch + Duration::from_secs_f64(end as f64 / RATE as f64) + Duration::from_millis(100);
        loop {
            self.collect(audio, epoch)?;
            let ready = !self.tracks.is_empty()
                && self
                    .tracks
                    .values()
                    .all(|track| track.next.is_some_and(|next| next >= end));
            if ready
                || audio.stopped.load(std::sync::atomic::Ordering::Relaxed)
                || Instant::now() >= deadline
            {
                return Ok(self.frame(start));
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    fn frame(&mut self, start: u64) -> Vec<u8> {
        let end = start + self.audio_per_frame as u64;
        let mut mix = vec![[0i64; 2]; self.audio_per_frame];
        self.tracks.retain(|_, track| {
            while let Some((at, samples)) = track.chunks.front() {
                if *at >= end {
                    break;
                }
                let stop = *at + samples.len() as u64;
                for pos in start.max(*at)..end.min(stop) {
                    let dst = &mut mix[(pos - start) as usize];
                    let pair = samples[(pos - *at) as usize];
                    dst[0] += i64::from(pair[0]);
                    dst[1] += i64::from(pair[1]);
                }
                if stop > end {
                    break;
                }
                track.chunks.pop_front();
            }
            // Drop retired streams without losing the resampling phase of a
            // live stream when a video boundary coincides with a callback.
            !track.chunks.is_empty() || track.next.is_some_and(|n| n + RATE / 4 >= end)
        });
        let mut out = Vec::with_capacity(self.audio_per_frame * 4);
        for sample in mix.into_iter().flatten() {
            let pcm = sample.clamp(i16::MIN as i64, i16::MAX as i64) as i16;
            out.extend_from_slice(&pcm.to_le_bytes());
        }
        out
    }
}
enum Clip {
    Avi(Avi),
    Mp4 {
        encoder: pocket_core::winceapi::recording_encoder::Mp4Encoder,
        width: u32,
        height: u32,
    },
}
struct EncodedFrame {
    pixels: image::RgbaImage,
    jpeg: Vec<u8>,
}
impl Clip {
    fn new(
        path: &Path,
        w: u32,
        h: u32,
        quality: u8,
        compressed: bool,
        fps: u32,
    ) -> io::Result<Self> {
        if compressed {
            let q = if quality < 60 {
                0
            } else if quality > 85 {
                2
            } else {
                1
            };
            Ok(Self::Mp4 {
                encoder: pocket_core::winceapi::recording_encoder::Mp4Encoder::open(
                    path, w, h, fps, q,
                )?,
                width: w,
                height: h,
            })
        } else {
            Ok(Self::Avi(Avi::new(path, w, h, fps)?))
        }
    }
    fn rollover(&self, w: u32, h: u32) -> bool {
        match self {
            Self::Avi(a) => a.width != w || a.height != h || a.position > 1_800_000_000,
            Self::Mp4 { width, height, .. } => *width != w || *height != h,
        }
    }
    fn frame(&mut self, video: &EncodedFrame, audio: &[u8]) -> io::Result<()> {
        match self {
            Self::Avi(a) => a.frame(&video.jpeg, audio),
            Self::Mp4 { encoder, .. } => encoder.frame(video.pixels.as_raw(), audio),
        }
    }
    /// AVI requires a sample in each constant-rate slot; MP4 represents a hold
    /// with timestamp spacing and keeps encoding its continuous audio only.
    fn hold(&mut self, video: &EncodedFrame, audio: &[u8]) -> io::Result<()> {
        match self {
            Self::Avi(a) => a.frame(&video.jpeg, audio),
            Self::Mp4 { encoder, .. } => encoder.hold_frame(audio),
        }
    }
    fn finish(&mut self) -> io::Result<()> {
        match self {
            Self::Avi(a) => a.finish(),
            Self::Mp4 { encoder, .. } => encoder.finish(),
        }
    }
}
fn encode(
    rx: Receiver<Frame>,
    audio: Arc<OutputRecording>,
    stop: Arc<Mutex<Option<Instant>>>,
    path: PathBuf,
    quality: u8,
    epoch: Instant,
    compressed: bool,
    fps: u32,
) -> io::Result<Vec<PathBuf>> {
    let audio_per_frame = RATE / u64::from(fps);
    let mut timeline = AudioTimeline::new(fps);
    let mut clip: Option<Clip> = None;
    let mut paths = Vec::new();
    let mut last: Option<EncodedFrame> = None;
    let mut global = 0u64;
    while let Ok(mut frame) = rx.recv() {
        timeline.collect(&audio, epoch)?;
        let (w, h) = frame.pixels.dimensions();
        if w == 0 || h == 0 || u64::from(w) * u64::from(h) > 33_554_432 {
            return Err(io::Error::other("Video dimensions exceed capture limit"));
        }
        let target = capture_slot(epoch, frame.at, fps);
        // Never mux two captures into the same output time slot.
        if global > target {
            continue;
        }
        if clip.as_ref().is_some_and(|c| c.rollover(w, h)) {
            if let Some(previous) = last.as_ref() {
                while global < target {
                    let pcm = timeline.ready_frame(&audio, epoch, global * audio_per_frame)?;
                    let clip = clip.as_mut().unwrap();
                    if global + 1 == target {
                        clip.frame(previous, &pcm)?;
                    } else {
                        clip.hold(previous, &pcm)?;
                    }
                    global += 1;
                }
            }

            if let Some(mut c) = clip.take() {
                c.finish()?;
            }
            last = None;
        }
        if clip.is_none() {
            let output = segment_path(&path, paths.len());
            clip = Some(Clip::new(&output, w, h, quality, compressed, fps)?);
            paths.push(output);
        }
        let target = capture_slot(epoch, frame.at, fps);
        draw_overlay(&mut frame.pixels, &frame.overlay);
        let mut jpeg = Vec::new();
        if !compressed {
            let rgb = image::DynamicImage::ImageRgba8(frame.pixels.clone()).into_rgb8();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, quality)
                .encode_image(&rgb)
                .map_err(io::Error::other)?;
        }
        let current = EncodedFrame {
            pixels: frame.pixels,
            jpeg,
        };
        // A delayed first capture still supplies the image at the clip origin.
        if last.is_none() && global < target {
            clip.as_mut().unwrap().frame(
                &current,
                &timeline.ready_frame(&audio, epoch, global * audio_per_frame)?,
            )?;
            global += 1;
        }
        while global < target {
            clip.as_mut().unwrap().hold(
                last.as_ref().unwrap_or(&current),
                &timeline.ready_frame(&audio, epoch, global * audio_per_frame)?,
            )?;
            global += 1;
        }
        clip.as_mut().unwrap().frame(
            &current,
            &timeline.ready_frame(&audio, epoch, global * audio_per_frame)?,
        )?;
        global += 1;
        last = Some(current);
    }
    timeline.collect(&audio, epoch)?;
    let end = stop
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .unwrap_or_else(Instant::now);
    let target =
        (end.saturating_duration_since(epoch).as_secs_f64() * f64::from(fps)).ceil() as u64;
    if let Some(mut c) = clip {
        if let Some(last) = last {
            while global < target {
                let pcm = timeline.ready_frame(&audio, epoch, global * audio_per_frame)?;
                if global + 1 == target {
                    c.frame(&last, &pcm)?;
                } else {
                    c.hold(&last, &pcm)?;
                }
                global += 1;
            }
        }
        c.finish()?;
    }
    if paths.is_empty() {
        return Err(io::Error::other("No visible game frames were recorded"));
    }
    Ok(paths)
}
fn segment_path(base: &Path, index: usize) -> PathBuf {
    if index == 0 {
        return base.to_owned();
    }
    base.with_file_name(format!(
        "{}_part{:03}.{}",
        base.file_stem().unwrap_or_default().to_string_lossy(),
        index + 1,
        base.extension().unwrap_or_default().to_string_lossy()
    ))
}
struct Avi {
    fps: u32,
    file: std::io::BufWriter<File>,
    width: u32,
    height: u32,
    position: u64,
    movi: u64,
    frames: u32,
    total: u64,
    video_len: u64,
    audio_len: u64,
    index: Vec<([u8; 4], u32, u32)>,
    finished: bool,
}
impl Avi {
    fn bytes(&mut self, b: &[u8]) -> io::Result<()> {
        self.file.write_all(b)?;
        self.position += b.len() as u64;
        Ok(())
    }
    fn u32(&mut self, n: u32) -> io::Result<()> {
        self.bytes(&n.to_le_bytes())
    }
    fn patch(&mut self, p: u64, n: u32) -> io::Result<()> {
        self.file.seek(SeekFrom::Start(p))?;
        self.file.write_all(&n.to_le_bytes())?;
        self.file.seek(SeekFrom::Start(self.position))?;
        Ok(())
    }
    fn list(&mut self, kind: &[u8; 4]) -> io::Result<u64> {
        self.bytes(b"LIST")?;
        let at = self.position;
        self.u32(0)?;
        self.bytes(kind)?;
        Ok(at)
    }
    fn end_list(&mut self, at: u64) -> io::Result<()> {
        self.patch(at, (self.position - at - 4) as u32)
    }
    fn new(path: &Path, width: u32, height: u32, fps: u32) -> io::Result<Self> {
        let file = File::options().write(true).create_new(true).open(path)?;
        let mut a = Self {
            fps,
            file: std::io::BufWriter::new(file),
            width,
            height,
            position: 0,
            movi: 0,
            frames: 0,
            total: 0,
            video_len: 0,
            audio_len: 0,
            index: Vec::new(),
            finished: false,
        };
        a.bytes(b"RIFF")?;
        a.u32(0)?;
        a.bytes(b"AVI ")?;
        let hdrl = a.list(b"hdrl")?;
        a.bytes(b"avih")?;
        a.u32(56)?;
        for n in [1_000_000 / fps, 0, 0, 0x10] {
            a.u32(n)?;
        }
        a.total = a.position;
        a.u32(0)?;
        for n in [0, 2, width * height * 3, width, height, 0, 0, 0, 0] {
            a.u32(n)?;
        }
        let video = a.list(b"strl")?;
        a.bytes(b"strh")?;
        a.u32(56)?;
        a.bytes(b"vidsMJPG")?;
        for n in [0, 0, 0, 1, fps, 0] {
            a.u32(n)?;
        }
        a.video_len = a.position;
        a.u32(0)?;
        for n in [width * height * 3, u32::MAX, 0] {
            a.u32(n)?;
        }
        for v in [0i16, 0, width as i16, height as i16] {
            a.bytes(&v.to_le_bytes())?;
        }
        a.bytes(b"strf")?;
        a.u32(40)?;
        a.u32(40)?;
        a.u32(width)?;
        a.u32(height)?;
        a.bytes(&[1, 0, 24, 0])?;
        a.bytes(b"MJPG")?;
        for n in [width * height * 3, 0, 0, 0, 0] {
            a.u32(n)?;
        }
        a.end_list(video)?;
        let sound = a.list(b"strl")?;
        a.bytes(b"strh")?;
        a.u32(56)?;
        a.bytes(b"auds\0\0\0\0")?;
        for n in [0, 0, 0, 4, RATE as u32 * 4, 0] {
            a.u32(n)?;
        }
        a.audio_len = a.position;
        a.u32(0)?;
        for n in [(RATE / u64::from(fps)) as u32 * 4, u32::MAX, 4, 0, 0] {
            a.u32(n)?;
        }
        a.bytes(b"strf")?;
        a.u32(16)?;
        a.bytes(&[1, 0, 2, 0])?;
        a.u32(RATE as u32)?;
        a.u32(RATE as u32 * 4)?;
        a.bytes(&[4, 0, 16, 0])?;
        a.end_list(sound)?;
        a.end_list(hdrl)?;
        a.movi = a.list(b"movi")?;
        Ok(a)
    }
    fn chunk(&mut self, id: [u8; 4], data: &[u8]) -> io::Result<()> {
        let offset = (self.position - (self.movi + 4)) as u32;
        self.bytes(&id)?;
        self.u32(data.len() as u32)?;
        self.bytes(data)?;
        if !data.len().is_multiple_of(2) {
            self.bytes(&[0])?;
        }
        self.index.push((id, offset, data.len() as u32));
        Ok(())
    }
    fn frame(&mut self, jpeg: &[u8], audio: &[u8]) -> io::Result<()> {
        self.chunk(*b"00dc", jpeg)?;
        self.chunk(*b"01wb", audio)?;
        self.frames += 1;
        Ok(())
    }
    fn finish(&mut self) -> io::Result<()> {
        if self.finished {
            return Ok(());
        }
        self.finished = true;
        self.end_list(self.movi)?;
        self.bytes(b"idx1")?;
        self.u32(self.index.len() as u32 * 16)?;
        for (id, off, len) in std::mem::take(&mut self.index) {
            self.bytes(&id)?;
            self.u32(if id == *b"00dc" { 0x10 } else { 0 })?;
            self.u32(off)?;
            self.u32(len)?;
        }
        self.patch(4, (self.position - 8) as u32)?;
        self.patch(self.total, self.frames)?;
        self.patch(self.video_len, self.frames)?;
        self.patch(
            self.audio_len,
            self.frames * (RATE / u64::from(self.fps)) as u32,
        )?;
        self.file.flush()
    }
}

impl Drop for Avi {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.finish();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn steering_marker_is_left_display_relative_and_clears_at_rest() {
        let mut recording = Recording::default();
        recording.set_touch_steering_enabled(true);
        recording.steering_axes = (590, -1000);
        for turns in 0..4 {
            let (x, y) = recording.steering_direction(turns).unwrap();
            assert!((x - 0.5).abs() < 0.001);
            assert_eq!(y, -1.0);
        }
        recording.steering_axes = (0, 0);
        assert!(recording.steering_direction(0).is_none());
    }
    #[test]
    fn steering_marker_combines_rotated_dpad_axes_without_affecting_lookup() {
        let mut recording = Recording::default();
        recording.set_touch_steering_enabled(true);
        // Guest right is displayed up with a 270-degree presentation rotation.
        recording.held_keys = vec![0x27, 0x28];
        assert_eq!(recording.steering_direction(3), Some((1.0, -1.0)));
        recording.set_touch_steering_enabled(false);
        assert!(recording.steering_direction(3).is_none());
    }
    #[test]
    fn six_presets_keep_old_configuration_and_select_sixty_fps() {
        let expected = [(50, 30), (75, 30), (92, 30), (50, 60), (75, 60), (92, 60)];
        for ((value, _), expected) in PRESETS.into_iter().zip(expected) {
            assert_eq!(preset(value), expected);
        }
        assert_eq!(preset("invalid"), (75, 30));
    }
    #[test]
    fn concurrent_output_streams_mix_without_inserting_silent_blocks() {
        let epoch = Instant::now();
        for fps in [30, 60] {
            let mut t = AudioTimeline::new(fps);
            for tick in 0..100 {
                for source in [1, 2] {
                    let rate = if source == 1 { 44100 } else { 48000 };
                    let level = if source == 1 {
                        0.5
                    } else if tick < 50 {
                        0.0
                    } else {
                        0.75
                    };
                    t.append(
                        pocket_core::kernel::audio::MixedAudio {
                            source,
                            rate,
                            channels: 1,
                            at: epoch + Duration::from_millis(tick * 10),
                            samples: vec![level; rate as usize / 100],
                        },
                        epoch,
                    );
                }
            }
            for frame in 0..fps {
                let pcm = t.frame(u64::from(frame) * RATE / u64::from(fps));
                let expected = if frame < fps / 2 { 16384i16 } else { i16::MAX };
                assert!(pcm.chunks_exact(2).all(|p| p == expected.to_le_bytes()));
            }
            assert!(t.tracks.values().all(|track| track.chunks.is_empty()));
        }
    }

    #[test]
    fn audio_frames_cover_exactly_one_second_at_both_rates() {
        for fps in [30, 60] {
            let mut t = AudioTimeline::new(fps);
            t.tracks
                .entry(0)
                .or_default()
                .chunks
                .push_back((0, vec![[1234, -1234]; RATE as usize]));
            let samples = RATE / u64::from(fps);
            let mut total = 0;
            for i in 0..u64::from(fps) {
                let pcm = t.frame(i * samples);
                assert_eq!(pcm.len(), samples as usize * 4);
                assert!(pcm.chunks_exact(4).all(|p| p == [0xd2, 0x04, 0x2e, 0xfb]));
                total += pcm.len();
            }
            assert_eq!(total, RATE as usize * 4);
        }
    }
    #[test]
    fn capture_slots_keep_every_near_vsync_frame_despite_early_late_jitter() {
        let epoch = Instant::now();
        let times_us = [0, 16400, 33800, 49900, 66500, 83900];
        let slots: Vec<_> = times_us
            .into_iter()
            .map(|us| capture_slot(epoch, epoch + Duration::from_micros(us), 60))
            .collect();
        assert_eq!(slots, [0, 1, 2, 3, 4, 5]);
        assert_eq!(
            capture_slot(epoch, epoch + Duration::from_secs(600), 60),
            36_000
        );
    }
    #[test]
    fn unlimited_paints_do_not_create_duplicate_output_slots_or_a_pause_backlog() {
        let epoch = Instant::now();
        let mut last = None;
        let mut slots = Vec::new();
        for ms in 0..1000 {
            let slot = capture_slot(epoch, epoch + Duration::from_millis(ms), 60);
            if last != Some(slot) {
                slots.push(slot);
                last = Some(slot);
            }
        }
        assert_eq!(slots, (0..=60).collect::<Vec<_>>());
        assert_eq!(
            capture_slot(epoch, epoch + Duration::from_secs(10), 60),
            600
        );
    }
    #[test]
    fn input_markers_have_independent_columns_and_no_aim_tap_trail() {
        let (tx, _rx) = mpsc::sync_channel(3);
        let mut r = Recording::default();
        r.session = Some(Session {
            tx,
            audio: Arc::new(OutputRecording::default()),
            stop: Arc::new(Mutex::new(None)),
            epoch: Instant::now(),
            last_slot: None,
            fps: 30,
        });
        r.observe(InputEvent::KeyDown { vk: 0x26 });
        r.observe(InputEvent::KeyDown { vk: 0xc2 });
        r.observe(InputEvent::StylusAim { x: 1, y: 0 });
        r.aim(1, 0);
        let overlay = r.overlay((240, 320), 0);
        assert_eq!(overlay.direction, Some(0x26));
        assert_eq!(overlay.button.as_deref(), Some("P2"));
        assert!(overlay.point.is_none());
        assert_eq!(overlay.lookup.as_deref(), Some("lookup right"));
        r.observe(InputEvent::PointerDown { x: 60, y: 160 });
        assert_eq!(r.overlay((240, 320), 1).point, Some((0.5, 0.25)));
        let old = Instant::now() - Duration::from_millis(1100);
        r.direction = Some((0x26, old));
        r.label = Some(("P2".into(), old));
        r.lookup = Some(("lookup right".into(), old));
        r.point = Some(((60, 160), old));
        // Held controls have no timeout and clear on their matching releases.
        assert_eq!(r.overlay((240, 320), 0).direction, Some(0x26));
        assert_eq!(r.overlay((240, 320), 0).button.as_deref(), Some("P2"));
        assert!(r.overlay((240, 320), 0).lookup.is_some());
        r.observe(InputEvent::KeyUp { vk: 0x26 });
        r.observe(InputEvent::KeyUp { vk: 0xc2 });
        r.observe(InputEvent::StylusAim { x: 0, y: 0 });
        assert!(r.overlay((240, 320), 0).point.is_some());
        r.observe(InputEvent::PointerMove { x: 120, y: 80 });
        assert_eq!(r.overlay((240, 320), 0).point, Some((0.5, 0.25)));
        r.observe(InputEvent::PointerUp { x: 120, y: 80 });
        r.observe(InputEvent::PointerMove { x: 200, y: 200 });
        let overlay = r.overlay((240, 320), 0);
        assert!(
            overlay.direction.is_none()
                && overlay.button.is_none()
                && overlay.lookup.is_none()
                && overlay.point.is_none()
        );
    }
    #[cfg(feature = "video-static")]
    #[test]
    fn compressed_recording_writes_mp4_through_native_ffmpeg() {
        let root = std::env::var_os("POCKETHLE_RECORDING_TEST_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                std::env::temp_dir().join(format!("pockethle-video-test-{}", std::process::id()))
            });
        std::fs::create_dir_all(&root).unwrap();
        for fps in [30, 60] {
            let path = root.join(format!("compressed-{fps}.mp4"));
            let _ = std::fs::remove_file(&path);
            let (tx, rx) = mpsc::sync_channel(3);
            let epoch = Instant::now();
            tx.send(Frame {
                at: epoch,
                pixels: image::RgbaImage::from_pixel(321, 241, image::Rgba([40, 120, 180, 255])),
                overlay: Overlay {
                    direction: Some(0x26),
                    button: Some("P2".into()),
                    lookup: Some("lookup right".into()),
                    ..Default::default()
                },
            })
            .unwrap();
            tx.send(Frame {
                at: epoch + Duration::from_millis(500),
                pixels: image::RgbaImage::from_pixel(321, 241, image::Rgba([180, 70, 30, 255])),
                overlay: Default::default(),
            })
            .unwrap();
            drop(tx);
            let paths = encode(
                rx,
                Arc::new(OutputRecording::default()),
                Arc::new(Mutex::new(Some(epoch + Duration::from_secs(1)))),
                path,
                75,
                epoch,
                true,
                fps,
            )
            .unwrap();
            assert_eq!(paths.len(), 1);
            let bytes = std::fs::read(&paths[0]).unwrap();
            assert!(bytes.len() > 1000);
            // Inspect actual MP4 track metadata, not encoder settings: the video
            // must hold the captured image for one second, with H.264/AAC tracks,
            // without re-encoding it fps times when no new capture exists.
            fn boxes(mut data: &[u8]) -> Vec<([u8; 4], &[u8])> {
                let mut result = Vec::new();
                while !data.is_empty() {
                    assert!(data.len() >= 8);
                    let size = u32::from_be_bytes(data[..4].try_into().unwrap()) as usize;
                    assert!(size >= 8 && size <= data.len());
                    result.push((data[4..8].try_into().unwrap(), &data[8..size]));
                    data = &data[size..];
                }
                result
            }
            fn child<'a>(data: &'a [u8], tag: &[u8; 4]) -> &'a [u8] {
                boxes(data)
                    .into_iter()
                    .find(|(kind, _)| kind == tag)
                    .unwrap()
                    .1
            }
            let movie = child(&bytes, b"moov");
            let mut video_found = false;
            let mut audio_found = false;
            for (_, track) in boxes(movie).into_iter().filter(|(tag, _)| tag == b"trak") {
                let media = child(track, b"mdia");
                let handler = child(media, b"hdlr");
                let samples = child(child(media, b"minf"), b"stbl");
                let description = child(samples, b"stsd");
                match &handler[8..12] {
                    b"vide" => {
                        assert_eq!(&description[12..16], b"avc1");
                        let header = child(media, b"mdhd");
                        assert_eq!(header[0], 0); // short fixture uses version 0
                        let timescale = u32::from_be_bytes(header[12..16].try_into().unwrap());
                        let duration = u32::from_be_bytes(header[16..20].try_into().unwrap());
                        assert_eq!(duration, timescale, "video duration must be one second");
                        let sizes = child(samples, b"stsz");
                        let count = u32::from_be_bytes(sizes[8..12].try_into().unwrap());
                        assert_eq!(count, 3, "two captures plus final duration marker must not encode every missing slot");
                        let timing = child(samples, b"stts");
                        let entries = u32::from_be_bytes(timing[4..8].try_into().unwrap()) as usize;
                        let mut slots = 0u64;
                        for i in 0..entries {
                            let at = 8 + 8 * i;
                            slots += u64::from(u32::from_be_bytes(
                                timing[at..at + 4].try_into().unwrap(),
                            )) * u64::from(u32::from_be_bytes(
                                timing[at + 4..at + 8].try_into().unwrap(),
                            ));
                        }
                        assert_eq!(
                            slots,
                            u64::from(timescale),
                            "sample timing must preserve wall-clock duration"
                        );
                        video_found = true;
                    }
                    b"soun" => {
                        assert_eq!(&description[12..16], b"mp4a");
                        audio_found = true;
                    }
                    _ => {}
                }
            }
            assert!(video_found && audio_found);
        }
    }

    #[test]
    fn recording_resizes_into_exact_display_resolution_segments() {
        let root = std::env::var_os("POCKETHLE_RECORDING_TEST_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                std::env::temp_dir().join(format!("pockethle-video-test-{}", std::process::id()))
            });
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("resize.avi");
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(segment_path(&path, 1));
        let (tx, rx) = mpsc::sync_channel(3);
        let epoch = Instant::now();
        let small = image::RgbaImage::from_pixel(321, 241, image::Rgba([200, 50, 20, 255]));
        let large = image::RgbaImage::from_pixel(640, 480, image::Rgba([20, 50, 200, 255]));
        tx.send(Frame {
            at: epoch,
            pixels: small.clone(),
            overlay: Overlay {
                direction: Some(0x26),
                button: Some("P1".into()),
                ..Default::default()
            },
        })
        .unwrap();
        tx.send(Frame {
            at: epoch + Duration::from_millis(500),
            pixels: large,
            overlay: Overlay::default(),
        })
        .unwrap();
        drop(tx);
        let paths = encode(
            rx,
            Arc::new(OutputRecording::default()),
            Arc::new(Mutex::new(Some(epoch + Duration::from_secs(1)))),
            path,
            75,
            epoch,
            false,
            30,
        )
        .unwrap();
        assert_eq!(paths.len(), 2);
        assert_eq!(small.get_pixel(15, 226).0, [200, 50, 20, 255]);
        assert!(paths.iter().all(|p| p.metadata().unwrap().len() > 1000));
    }
}

#[cfg(test)]
mod gizmondo_label_tests {
    use super::*;
    #[test]
    fn gizmondo_recording_uses_console_labels_that_fit_the_existing_marker() {
        for (vk, label) in [
            (0x0d, "PLAY"),
            (0x11, "STOP"),
            (0x10, "REW"),
            (0x20, "FWD"),
            (0x09, "L"),
            (0x1b, "R"),
            (0x70, "HOME"),
            (0x71, "VOL"),
            (0x72, "BRIGHTNESS"),
            (0x73, "GEOFENCE"),
            (0x7a, "POWER"),
        ] {
            assert_eq!(key_label(vk, true), label);
            assert!(label.len() <= 10);
        }
        assert_eq!(key_label(0x0d, false), "ACT");
        assert_eq!(key_label(0x11, false), "A");
        assert_eq!(key_label(0x10, false), "C");
        assert_eq!(key_label(0x20, false), "B");
        assert_eq!(key_label(0xc1, false), "P1");
        assert_eq!(key_label(0x26, true), "Up");
    }
    #[test]
    fn longer_function_labels_are_fully_visible_and_short_markers_stay_unchanged() {
        let mut before = image::RgbaImage::new(320, 240);
        let mut after = before.clone();
        circle(&mut before, 52, 221, 14);
        label_marker(&mut after, 52, 221, 14, 14);
        assert_eq!(before, after);
        draw_overlay(
            &mut after,
            &Overlay {
                button: Some("BRIGHTNESS".into()),
                ..Default::default()
            },
        );
        assert!(after
            .enumerate_pixels()
            .any(|(x, _, p)| x >= 96 && p[0] > 220 && p[1] > 220 && p[2] > 220));
    }
    #[test]
    fn changing_recording_profile_updates_the_held_button_label() {
        let mut recording = Recording::default();
        recording.held_keys = vec![0x0d];
        recording.refresh_keys(Instant::now());
        assert_eq!(recording.label.as_ref().unwrap().0, "ACT");
        recording.set_gizmondo(true);
        assert_eq!(recording.label.as_ref().unwrap().0, "PLAY");
        recording.set_gizmondo(false);
        assert_eq!(recording.label.as_ref().unwrap().0, "ACT");
    }
}
