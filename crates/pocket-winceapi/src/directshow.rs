//! DirectShow playback through statically linked FFmpeg. Guest memory is
//! accessed only by the emulator thread; decoder workers own host buffers.
use crate::{CallCtx, WinCeDispatcher};
#[path = "directshow_audio.rs"]
mod audio;
pub(crate) use audio::validate as validate_media_balance;
pub use audio::{
    capture_snapshot_media_balance, restore_snapshot_media_balance, MediaBalanceSnapshot,
};
#[path = "directshow_enumeration.rs"]
mod enumeration;
#[path = "directshow_events.rs"]
mod events;
pub(crate) use events::validate as validate_media_events;
pub use events::{
    capture_snapshot_media_events, restore_snapshot_media_events, MediaEventSnapshot,
};
#[path = "directshow_extended.rs"]
mod extended;
use extended::{extended, present, render_video};
use pocket_kernel::{audio::GuestFormat, DispatchOutcome, KernelError};
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    time::{Duration, Instant},
};
pub(crate) const CLASS: [u8; 16] = [
    0xb3, 0xeb, 0x36, 0xe4, 0x4f, 0x52, 0xce, 0x11, 0x9f, 0x53, 0, 0x20, 0xaf, 0x0b, 0xa7, 0x70,
];
/// Both graph managers execute interface calls on their guest caller. Decoder
/// workers own host buffers, independently of COM's optional manager thread.
pub(crate) fn is_class(class: &[u8]) -> bool {
    class == CLASS || (class.len() == 16 && class[0] == 0xb8 && class[1..] == CLASS[1..])
}
const UNKNOWN: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];
const TAIL: [u8; 12] = [
    0xd4, 0x0a, 0xce, 0x11, 0xb0, 0x3a, 0, 0x20, 0xaf, 0x0b, 0xa7, 0x70,
];
const KINDS: [(&str, u32, usize); 14] = [
    ("graph", 0x56a868a9, 18),
    ("enum", 0x56a86893, 7),
    ("decoder", 0x56a86895, 15),
    ("control", 0x56a868b1, 16),
    ("event", 0x56a868b6, 13),
    ("sink", 0x56a868a2, 4),
    ("eventex", 0x56a868c0, 16),
    ("filter", 0x56a86899, 15),
    ("window", 0x56a868b4, 46),
    ("audio", 0x56a868b3, 11),
    ("filtergraph", 0x56a8689f, 11),
    ("seeking", 0x36b73880, 20),
    ("position", 0x56a868b2, 18),
    ("video", 0x56a868b5, 39),
];
fn kind(iid: &[u8]) -> Option<&'static str> {
    if iid
        == [
            0x80, 0x38, 0xb7, 0x36, 0xc8, 0xc2, 0xcf, 0x11, 0x8b, 0x46, 0, 0x80, 0x5f, 0x6c, 0xef,
            0x60,
        ]
    {
        return Some("seeking");
    }
    if iid == UNKNOWN {
        return Some("graph");
    }
    if iid.len() != 16 || iid[4..] != TAIL {
        return None;
    }
    let id = u32::from_le_bytes(iid[..4].try_into().ok()?);
    KINDS
        .iter()
        .find(|(k, n, _)| !matches!(*k, "seeking" | "enum" | "decoder") && *n == id)
        .map(|(k, _, _)| *k)
}
// Only the static FFmpeg worker constructs packets in production builds.
#[cfg_attr(not(feature = "video-static"), allow(dead_code))]
enum Packet {
    Audio(Vec<i16>),
    Frame(Vec<u8>),
    End,
    Error(String),
}
#[derive(Clone, Copy, Default, serde::Serialize, serde::Deserialize)]
struct Info {
    duration: f64,
    width: u32,
    height: u32,
    interval: f64,
    bitrate: i64,
}
struct Movie {
    guest_path: Option<String>,
    snapshot_waits: Option<Vec<(usize, Duration)>>,
    snapshot_resume_clock: bool,
    completion_delay: Option<Duration>,
    path: Option<std::path::PathBuf>,
    info: Info,
    offset: f64,
    stop: f64,
    cancel: Option<Arc<AtomicBool>>,
    worker: Option<std::thread::JoinHandle<()>>,
    visible: bool,
    frame_ready_sent: bool,
    frame_ready_pending: bool,
    presented: Option<PresentationKey>,
    window: [i32; 4],
    source: Option<[i32; 4]>,
    destination: Option<[i32; 4]>,
    window_properties: [u32; 46],
    objects: HashMap<String, (u32, u32)>,
    receiver: Option<mpsc::Receiver<Packet>>,
    playing: bool,
    completion_waits: HashMap<usize, Instant>,
    is_paused: bool,
    paused: Duration,
    start: Option<Instant>,
    frame_number: u64,
    frame: Option<Vec<u8>>,
    pending: Option<Vec<u8>>,
    ended: bool,
    completed: bool,
    completion_code: u32,
    audio: Option<Vec<i16>>,
    audio_queued: bool,
    audio_end: u64,
    notify: u32,
    notify_msg: u32,
    notify_param: u32,
    notify_flags: u32,
    volume: i32,
    balance: i32,
    events: std::collections::VecDeque<[u32; 3]>,
}
impl Movie {
    fn new() -> Self {
        Self {
            guest_path: None,
            snapshot_waits: None,
            snapshot_resume_clock: false,
            completion_delay: None,
            path: None,
            info: Info::default(),
            offset: 0.0,
            stop: 0.0,
            cancel: None,
            worker: None,
            presented: None,
            visible: true,
            frame_ready_sent: false,
            frame_ready_pending: false,
            window: [0; 4],
            source: None,
            destination: None,
            window_properties: {
                let mut v = [0; 46];
                v[13] = u32::MAX;
                v[15] = 1;
                v
            },
            objects: HashMap::new(),
            receiver: None,
            playing: false,
            completion_waits: HashMap::new(),
            is_paused: false,
            paused: Duration::ZERO,
            start: None,
            frame_number: 0,
            frame: None,
            pending: None,
            ended: false,
            completed: false,
            completion_code: 1,
            audio: None,
            audio_queued: false,
            audio_end: 0,
            notify: 0,
            notify_msg: 0,
            notify_param: 0,
            notify_flags: 0,
            volume: 0,
            balance: 0,
            events: Default::default(),
        }
    }
}
#[path = "directshow_snapshot.rs"]
mod snapshot;
pub(crate) use snapshot::{capture_graphs, restore_graphs, GraphSnapshot};

thread_local! { static MOVIES: Mutex<HashMap<u32, Movie>> = Mutex::new(HashMap::new()); }
fn exports(ctx: &CallCtx<'_>, name: &str) -> u32 {
    ctx.kernel
        .dynamic_exports
        .get(&pocket_kernel::OLE32_MODULE_HANDLE)
        .and_then(|v| v.get(name))
        .copied()
        .unwrap_or(0)
}
pub fn register(d: &mut WinCeDispatcher) {
    for (kind, _, slots) in KINDS {
        for slot in 0..slots {
            d.register_handler("ole32.dll", &format!("ds_{kind}_{slot}"), method);
        }
    }
}
fn allocate(ctx: &mut CallCtx<'_>, root: u32, k: &str) -> Result<Option<(u32, u32)>, KernelError> {
    let slots = KINDS.iter().find(|(n, _, _)| *n == k).unwrap().2;
    let addresses: Vec<_> = (0..slots)
        .map(|i| exports(ctx, &format!("ds_{k}_{i}")))
        .collect();
    if addresses.contains(&0) {
        return Ok(None);
    }
    let table = ctx.kernel.heap.alloc(slots as u32 * 4).unwrap_or(0);
    let object = ctx
        .kernel
        .heap
        .alloc(if k == "enum" { 20 } else { 12 })
        .unwrap_or(0);
    if table == 0 || object == 0 {
        if table != 0 {
            ctx.kernel.heap.free(table);
        }
        if object != 0 {
            ctx.kernel.heap.free(object);
        }
        return Ok(None);
    }
    let initialized = (|| -> Result<(), KernelError> {
        for (i, v) in addresses.iter().enumerate() {
            ctx.cpu.write_mem(table + i as u32 * 4, &v.to_le_bytes())?;
        }
        ctx.cpu.write_mem(object, &table.to_le_bytes())?;
        ctx.cpu.write_mem(object + 4, &1u32.to_le_bytes())?;
        ctx.cpu.write_mem(
            object + 8,
            &(if root == 0 { object } else { root }).to_le_bytes(),
        )?;
        Ok(())
    })();
    if let Err(error) = initialized {
        ctx.kernel.heap.free(object);
        ctx.kernel.heap.free(table);
        return Err(error);
    }
    Ok(Some((object, table)))
}
pub(crate) fn create(
    ctx: &mut CallCtx<'_>,
    iid: &[u8],
    out: u32,
) -> Result<DispatchOutcome, KernelError> {
    MOVIES.with(|registry| {
        if out == 0
            || ctx
                .cpu
                .check_guest_access(out, 4, pocket_cpu::Prot::WRITE)
                .is_err()
        {
            return Ok(DispatchOutcome::ReturnedR0(0x80004003));
        }
        ctx.cpu.write_mem(out, &0u32.to_le_bytes())?;
        let Some(k) = kind(iid) else {
            return Ok(DispatchOutcome::ReturnedR0(0x80004002));
        };
        let Some((root, table)) = allocate(ctx, 0, "graph")? else {
            return Ok(DispatchOutcome::ReturnedR0(0x8007000e));
        };
        let mut movie = Movie::new();
        movie.objects.insert("graph".into(), (root, table));
        let object = if k == "graph" {
            root
        } else {
            let pair = match allocate(ctx, root, k) {
                Ok(Some(pair)) => pair,
                Ok(None) => {
                    movie.release_objects(&mut ctx.kernel.heap);
                    return Ok(DispatchOutcome::ReturnedR0(0x8007000e));
                }
                Err(error) => {
                    movie.release_objects(&mut ctx.kernel.heap);
                    return Err(error);
                }
            };
            movie.objects.insert(k.into(), pair);
            pair.0
        };
        if let Err(error) = ctx.cpu.write_mem(out, &object.to_le_bytes()) {
            movie.release_objects(&mut ctx.kernel.heap);
            return Err(error.into());
        }
        registry.lock().unwrap().insert(root, movie);
        log::info!("DirectShow FilterGraph created at 0x{root:08x}");
        Ok(DispatchOutcome::ReturnedR0(0))
    })
}
fn read_path(ctx: &mut CallCtx<'_>, pointer: u32) -> Result<String, KernelError> {
    let mut text = Vec::new();
    for i in 0..32768u32 {
        let v = ctx.cpu.read_mem(pointer + i * 2, 2)?;
        let v = u16::from_le_bytes([v[0], v[1]]);
        if v == 0 {
            break;
        }
        text.push(v);
    }
    Ok(String::from_utf16_lossy(&text))
}
type Decoded = (
    mpsc::Receiver<Packet>,
    Info,
    Arc<AtomicBool>,
    std::thread::JoinHandle<()>,
);
#[cfg(not(feature = "video-static"))]
fn decode(_path: std::path::PathBuf, _start: f64, _stop: f64) -> Result<Decoded, String> {
    Err("PocketHLE-Reborn was compiled without the video-static feature".into())
}
#[cfg(feature = "video-static")]
fn decode(path: std::path::PathBuf, start: f64, stop: f64) -> Result<Decoded, String> {
    use crate::media_static::Decoder;
    let mut video = Decoder::open(&path, true, 0, 0)?;
    let mut audio = Decoder::open(&path, false, 0, 0)?;
    let (duration, width, height, interval, bitrate) = video
        .as_ref()
        .or(audio.as_ref())
        .ok_or("Media contains no supported streams")?
        .info();
    if !duration.is_finite() || duration < 0.0 {
        return Err("Invalid media duration".into());
    }
    let info = Info {
        duration,
        width,
        height,
        interval,
        bitrate,
    };
    if start > 0.0 {
        if let Some(video) = video.as_mut() {
            video.seek(start)?;
        }
    }
    let (tx, rx) = mpsc::sync_channel(3);
    let cancel = Arc::new(AtomicBool::new(false));
    let canceled = cancel.clone();
    let worker = std::thread::spawn(move || {
        let mut run = || -> Result<(), String> {
            if let Some(mut audio) = audio.take() {
                let mut samples = Vec::new();
                let mut cursor = 0usize;
                let first = (start * 44100.0) as usize * 2;
                let last = (stop.min(duration) * 44100.0) as usize * 2;
                while let Some((bytes, _)) = audio.next()? {
                    if canceled.load(Ordering::Acquire) {
                        return Ok(());
                    }
                    for pair in bytes.chunks_exact(2) {
                        if cursor >= first && cursor < last {
                            samples.push(i16::from_ne_bytes([pair[0], pair[1]]));
                        }
                        cursor += 1;
                    }
                    if cursor >= last {
                        break;
                    }
                    if samples.len() > 64 * 1024 * 1024 {
                        return Err("DirectShow PCM exceeds 128 MiB limit".into());
                    }
                }
                if tx.send(Packet::Audio(samples)).is_err() {
                    return Ok(());
                }
            }
            let mut previous: Option<Vec<u8>> = None;
            let mut emitted = 0u64;
            if let Some(video) = video.as_mut() {
                while let Some((frame, seconds)) = video.next()? {
                    if canceled.load(Ordering::Acquire) {
                        return Ok(());
                    }
                    if !seconds.is_finite() {
                        return Err("Invalid video timestamp".into());
                    }
                    if seconds < start {
                        continue;
                    }
                    if seconds >= stop {
                        break;
                    }
                    let due = ((seconds - start) * 30.0).round() as u64;
                    if let Some(held) = previous.as_ref() {
                        while emitted < due {
                            if tx.send(Packet::Frame(held.clone())).is_err() {
                                return Ok(());
                            }
                            emitted += 1;
                        }
                    }
                    previous = Some(frame);
                }
            }
            if let Some(frame) = previous {
                if tx.send(Packet::Frame(frame)).is_err() {
                    return Ok(());
                }
            }
            let _ = tx.send(Packet::End);
            Ok(())
        };
        if let Err(e) = run() {
            let _ = tx.send(Packet::Error(e));
        }
    });
    Ok((rx, info, cancel, worker))
}
impl Movie {
    fn release_objects(&mut self, heap: &mut pocket_kernel::Heap) {
        for (_, (object, table)) in self.objects.drain() {
            heap.free(object);
            heap.free(table);
        }
    }
    fn cancel_decode(&mut self) {
        if let Some(c) = self.cancel.take() {
            c.store(true, Ordering::Release);
        }
        // Disconnect the bounded channel before joining: the decoder may be sending.
        self.receiver = None;
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
    fn position(&self) -> f64 {
        (self.offset + elapsed(self).as_secs_f64()).min(self.stop)
    }
}
impl Drop for Movie {
    fn drop(&mut self) {
        self.cancel_decode();
    }
}
fn restart(
    kernel: &mut pocket_kernel::KernelState,
    id: u32,
    m: &mut Movie,
    start: f64,
    stop: f64,
) -> Result<u32, KernelError> {
    if !start.is_finite()
        || !stop.is_finite()
        || start < 0.0
        || stop < start
        || stop > m.info.duration
    {
        return Ok(0x80070057);
    }
    let Some(path) = m.path.clone() else {
        return Ok(0x80040209);
    };
    let decoded = match decode(path, start, stop) {
        Ok(d) => d,
        Err(_) => return Ok(0x80004005),
    };
    m.cancel_decode();
    kernel.audio.stop_mas_stream(id);
    m.receiver = Some(decoded.0);
    m.cancel = Some(decoded.2);
    m.worker = Some(decoded.3);
    m.offset = start;
    m.stop = stop;
    m.presented = None;
    m.frame = None;
    m.pending = None;
    m.frame_number = 0;
    m.ended = false;
    m.completed = false;
    m.completion_code = 1;
    m.start = None;
    m.paused = Duration::ZERO;
    m.audio = None;
    m.audio_queued = false;
    m.audio_end = 0;
    m.completion_waits.clear();
    m.snapshot_waits = None;
    m.snapshot_resume_clock = false;
    m.completion_delay = None;
    Ok(0)
}
fn write_output(ctx: &mut CallCtx<'_>, pointer: u32, bytes: &[u8]) -> Result<u32, KernelError> {
    if pointer == 0
        || ctx
            .cpu
            .check_guest_access(pointer, bytes.len() as u32, pocket_cpu::Prot::WRITE)
            .is_err()
    {
        return Ok(0x80004003);
    }
    ctx.cpu.write_mem(pointer, bytes)?;
    Ok(0)
}
fn media_time(value: f64) -> i64 {
    (value * 10_000_000.0).round() as i64
}
const TIME_FORMAT: [u8; 16] = [
    0x74, 0x55, 0x78, 0x7b, 0x82, 0x8c, 0xcf, 0x11, 0xbc, 0x0c, 0, 0xaa, 0, 0xac, 0x74, 0xf6,
];

fn root(ctx: &mut CallCtx<'_>, this: u32) -> Result<u32, KernelError> {
    Ok(ctx.cpu.read_u32_le(this + 8)?)
}
fn elapsed(m: &Movie) -> Duration {
    m.paused + m.start.map(|v| v.elapsed()).unwrap_or_default()
}
// IVideoWindow::AutoShow defaults on: Colors hides the owner window while
// preparing its graph, then relies on Run to reveal it. An explicit hide during
// playback remains effective until the next actual graph state transition.
fn auto_show(m: &mut Movie) {
    if m.window_properties[13] != 0 {
        m.visible = true;
        m.presented = None;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct PresentationKey {
    frame: u64,
    window: [i32; 4],
    source: Option<[i32; 4]>,
    destination: Option<[i32; 4]>,
    occlusion: Option<[i32; 4]>,
    framebuffer_revision: u64,
    authority_epoch: u64,
}

impl PresentationKey {
    fn new(
        movie: &Movie,
        framebuffer: Option<&pocket_kernel::framebuffer::deferred::DeferredFramebuffer>,
        occlusion: Option<[i32; 4]>,
    ) -> Self {
        Self {
            frame: movie.frame_number,
            window: movie.window,
            source: movie.source,
            destination: movie.destination,
            occlusion,
            framebuffer_revision: framebuffer.map_or(0, |fb| fb.frame_counter),
            authority_epoch: framebuffer.map_or(0, |fb| fb.authority_epoch()),
        }
    }
}

fn present_guest_video(
    cpu: &mut dyn pocket_cpu::Cpu,
    kernel: &mut pocket_kernel::KernelState,
    movie: &mut Movie,
) -> Result<(), KernelError> {
    let Some(frame) = movie.frame.as_ref().filter(|_| movie.visible) else {
        return Ok(());
    };
    if kernel.modal.is_some()
        || kernel.modal_dialog.is_some()
        || kernel.framebuffer.has_system_video()
    {
        return Ok(());
    }
    let owner = movie.window_properties[29];
    if owner != 0
        && (!crate::coredll::window_is_visible(kernel, owner)
            || kernel.covered_by_foreground_window(owner))
    {
        return Ok(());
    }
    // A native topmost popup can cover just part of the renderer's window.
    // Keep its pixels intact even when another decoded frame arrives.
    let foreground = kernel.active_window;
    let occlusion = if foreground != owner
        && foreground != movie.notify
        && kernel
            .window_styles
            .get(&foreground)
            .is_some_and(|&(style, extended)| {
                style & 0x4000_0000 == 0 && extended & 0x0000_0008 != 0
            })
        && crate::coredll::window_is_visible(kernel, foreground)
    {
        kernel
            .native_window_screen_rect(foreground)
            .map(|(x, y, width, height)| [x, y, x.saturating_add(width), y.saturating_add(height)])
    } else {
        None
    };
    if movie.presented
        != Some(PresentationKey::new(
            movie,
            Some(&kernel.framebuffer),
            occlusion,
        ))
    {
        present(cpu, kernel, movie, frame, occlusion)?;
        movie.presented = Some(PresentationKey::new(
            movie,
            Some(&kernel.framebuffer),
            occlusion,
        ));
    }
    Ok(())
}

pub(crate) fn finish_presentation(
    cpu: &mut dyn pocket_cpu::Cpu,
    kernel: &mut pocket_kernel::KernelState,
) -> Result<(), KernelError> {
    MOVIES.with(|registry| {
        let mut movies = registry.lock().unwrap();
        for (&id, movie) in &mut *movies {
            if id == SYSTEM_PLAYER {
                continue;
            }
            present_guest_video(cpu, kernel, movie)?;
        }
        Ok(())
    })
}

fn update(ctx: &mut CallCtx<'_>, id: u32, m: &mut Movie) -> Result<(), KernelError> {
    update_with_preroll(ctx, id, m, false)
}
fn update_with_preroll(
    ctx: &mut CallCtx<'_>,
    id: u32,
    m: &mut Movie,
    preroll: bool,
) -> Result<(), KernelError> {
    if let Some(waits) = m.snapshot_waits.take() {
        let now = Instant::now();
        m.completion_waits = waits
            .into_iter()
            .map(|(thread, elapsed)| (thread, now.checked_sub(elapsed).unwrap_or(now)))
            .collect();
    }
    if std::mem::take(&mut m.snapshot_resume_clock) && m.playing {
        m.start = Some(Instant::now());
    }
    let preview = (id == SYSTEM_PLAYER || preroll) && m.is_paused && m.frame.is_none() && !m.ended;
    if !m.playing && !preview {
        return Ok(());
    }
    let mut budget = 64;
    loop {
        if budget == 0 {
            break;
        }
        budget -= 1;
        if let Some(frame) = m.pending.take() {
            if !preview && m.start.is_none() {
                m.start = Some(Instant::now());
            }
            let due = Duration::from_secs_f64(m.frame_number as f64 / 30.0);
            if !preview && elapsed(m) < due {
                m.pending = Some(frame);
                break;
            }
            m.frame = Some(frame);
            m.frame_number += 1;
            if preview {
                break;
            }
            // WinCE's renderer announces readiness even if the owner has
            // parked its window off-screen while waiting for this event.
            if !m.frame_ready_sent {
                m.frame_ready_sent = true;
                m.frame_ready_pending = true;
                if m.notify != 0 && m.notify_msg != 0 && m.notify_flags == 0 {
                    ctx.kernel.posted_messages.push_back((
                        m.notify,
                        m.notify_msg,
                        0,
                        m.notify_param,
                    ));
                }
            }
        }
        let packet = m.receiver.as_ref().and_then(|r| r.try_recv().ok());
        match packet {
            Some(Packet::Audio(audio)) => {
                m.audio = Some(audio);
                if !preview && m.info.width == 0 && m.start.is_none() {
                    m.start = Some(Instant::now());
                }
            }
            Some(Packet::Frame(frame)) => m.pending = Some(frame),
            Some(Packet::End) => {
                m.ended = true;
                break;
            }
            Some(Packet::Error(e)) => {
                log::error!("DirectShow: {e}");
                m.ended = true;
                m.completed = true;
                m.completion_code = 3;
                m.playing = false;
                if m.notify != 0 && m.notify_msg != 0 && m.notify_flags == 0 {
                    ctx.kernel.posted_messages.push_back((
                        m.notify,
                        m.notify_msg,
                        0,
                        m.notify_param,
                    ));
                }
                break;
            }
            None => break,
        }
    }
    if m.start.is_some() && !m.audio_queued {
        if let Some(samples) = m.audio.take() {
            ctx.kernel.audio.start();
            audio::apply(&ctx.kernel.audio, id, m);
            m.audio_end = ctx.kernel.audio.queue_mas_samples(
                id,
                GuestFormat {
                    sample_rate: 44100,
                    channels: 2,
                    bits_per_sample: 16,
                },
                &samples,
            );
        }
        m.audio_queued = true;
    }
    if id == SYSTEM_PLAYER {
        if let Some(frame) = m.frame.as_ref().filter(|_| m.visible) {
            let key = PresentationKey::new(m, None, None);
            if m.presented != Some(key) {
                let mut image = pocket_kernel::Framebuffer::new(
                    ctx.kernel.framebuffer.width,
                    ctx.kernel.framebuffer.height,
                );
                if let Some(pixels) = render_video(&image, m, frame, None) {
                    image.pixels = pixels;
                    ctx.kernel.framebuffer.replace_system_video(Some(image));
                    ctx.kernel.invalidate_presentation();
                }
                m.presented = Some(key);
            }
        }
    } else {
        present_guest_video(ctx.cpu, ctx.kernel, m)?;
    }
    if !preview
        && m.ended
        && m.pending.is_none()
        && elapsed(m)
            >= m.completion_delay
                .unwrap_or_else(|| Duration::from_secs_f64(m.frame_number as f64 / 30.0))
        && ctx.kernel.audio.mas_playback_cursor(id) >= m.audio_end
        && !m.completed
    {
        m.completed = true;
        m.playing = false;
        m.paused = elapsed(m);
        m.start = None;
        log::info!("DirectShow playback completed ({})", m.frame_number);
        if m.notify != 0 && m.notify_msg != 0 && m.notify_flags == 0 {
            ctx.kernel
                .posted_messages
                .push_back((m.notify, m.notify_msg, 0, m.notify_param));
        }
    }
    Ok(())
}
// Graph IDs are guest object addresses. Zero is reserved for the system player,
// which does not expose a DirectShow COM object to the launching application.
const SYSTEM_PLAYER: u32 = 0;

#[derive(Clone, Debug, PartialEq)]
pub struct SystemMediaStatus {
    pub paused: bool,
    pub duration: f64,
    offset: f64,
    elapsed: Duration,
    started: Option<Instant>,
}

impl SystemMediaStatus {
    pub fn position(&self) -> f64 {
        (self.offset
            + (self.elapsed
                + self
                    .started
                    .map(|start| start.elapsed())
                    .unwrap_or_default())
            .as_secs_f64())
        .min(self.duration)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SystemMediaCommand {
    TogglePause,
    Stop,
    Rewind,
    Forward,
}

#[derive(Default)]
pub struct SystemMediaInput {
    keys: std::collections::HashSet<u16>,
    pointer: bool,
}

impl SystemMediaInput {
    /// Capture both edges of a press, even if playback ends before release.
    pub fn capture(
        &mut self,
        event: pocket_kernel::InputEvent,
        active: bool,
        commands: &mut Vec<SystemMediaCommand>,
    ) -> bool {
        use pocket_kernel::InputEvent::*;
        match event {
            KeyDown { vk } if active => {
                self.keys.insert(vk);
                true
            }
            KeyUp { vk } if self.keys.remove(&vk) => {
                if active {
                    let command = match vk {
                        0x0d | 0xc3 => Some(SystemMediaCommand::TogglePause),
                        0x11 | 0x1b | 0xc4 => Some(SystemMediaCommand::Stop),
                        0x10 | 0xc2 => Some(SystemMediaCommand::Rewind),
                        0x20 | 0xc1 => Some(SystemMediaCommand::Forward),
                        _ => None,
                    };
                    commands.extend(command);
                }
                true
            }
            PointerDown { .. } if active => {
                self.pointer = true;
                true
            }
            PointerMove { .. } => active || self.pointer,
            PointerUp { .. } => std::mem::take(&mut self.pointer),
            Text { .. } | TouchSteeringPosition { .. } | StylusAim { .. } | MouseMessage { .. } => {
                active
            }
            _ => false,
        }
    }
}

pub fn system_media_status() -> Option<SystemMediaStatus> {
    MOVIES.with(|registry| {
        let movies = registry.lock().unwrap();
        let movie = movies.get(&SYSTEM_PLAYER)?;
        Some(SystemMediaStatus {
            paused: movie.is_paused,
            duration: movie.info.duration,
            offset: movie.offset,
            elapsed: movie.paused,
            started: movie.start,
        })
    })
}

fn clear_system_media_output(kernel: &mut pocket_kernel::KernelState) {
    kernel.audio.stop_mas_stream(SYSTEM_PLAYER);
    if kernel.framebuffer.replace_system_video(None) {
        kernel.invalidate_presentation();
    }
}

pub fn system_media_command(kernel: &mut pocket_kernel::KernelState, command: SystemMediaCommand) {
    MOVIES.with(|registry| {
        let mut movies = registry.lock().unwrap();
        match command {
            SystemMediaCommand::TogglePause => {
                let Some(movie) = movies.get_mut(&SYSTEM_PLAYER) else {
                    return;
                };
                movie.is_paused = !movie.is_paused;
                movie.playing = !movie.is_paused;
                if movie.is_paused {
                    movie.paused = elapsed(movie);
                    movie.start = None;
                } else if movie.frame.is_some() || movie.audio.is_some() {
                    movie.start = Some(Instant::now());
                }
                kernel
                    .audio
                    .pause_mas_stream(SYSTEM_PLAYER, movie.is_paused);
            }
            SystemMediaCommand::Rewind | SystemMediaCommand::Forward => {
                let Some(movie) = movies.get_mut(&SYSTEM_PLAYER) else {
                    return;
                };
                if movie.stop.is_finite() && movie.stop > 0.0 {
                    let delta = match command {
                        SystemMediaCommand::Rewind => -10.0,
                        _ => 10.0,
                    };
                    let target = (movie.position() + delta).clamp(0.0, movie.stop);
                    match restart(kernel, SYSTEM_PLAYER, movie, target, movie.stop) {
                        Ok(0) => {}
                        Ok(code) => log::warn!("System media seek failed: {code:#010x}"),
                        Err(error) => log::warn!("System media seek failed: {error}"),
                    }
                }
            }
            SystemMediaCommand::Stop => {
                if movies.remove(&SYSTEM_PLAYER).is_some() {
                    clear_system_media_output(kernel);
                }
            }
        }
    });
}

pub(crate) fn play_system_media(ctx: &mut CallCtx<'_>, path: &str) -> Result<(), u32> {
    let host = ctx
        .kernel
        .vfs
        .resolve(path)
        .filter(|path| path.is_file())
        .ok_or(2u32)?;
    let (receiver, info, cancel, worker) =
        decode(host.clone(), 0.0, f64::MAX).map_err(|error| {
            log::warn!("System media player could not open {path:?}: {error}");
            1155u32
        })?;
    let mut movie = Movie::new();
    movie.path = Some(host);
    movie.guest_path = Some(path.to_owned());
    movie.info = info;
    movie.stop = info.duration;
    movie.receiver = Some(receiver);
    movie.cancel = Some(cancel);
    movie.worker = Some(worker);
    movie.playing = true;
    clear_system_media_output(ctx.kernel);
    MOVIES.with(|registry| {
        registry.lock().unwrap().insert(SYSTEM_PLAYER, movie);
    });
    log::info!("System media player opened {path:?}");
    Ok(())
}

pub(crate) fn service(ctx: &mut CallCtx<'_>) -> Result<(), KernelError> {
    MOVIES.with(|registry| {
        let mut movies = registry.lock().unwrap();
        for (&id, m) in movies.iter_mut() {
            update(ctx, id, m)?;
        }
        if movies
            .get(&SYSTEM_PLAYER)
            .is_some_and(|movie| movie.completed)
        {
            movies.remove(&SYSTEM_PLAYER);
            clear_system_media_output(ctx.kernel);
        }
        Ok(())
    })
}
fn method(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    MOVIES.with(|registry| {
        let name = ctx.thunk.friendly_name.clone().unwrap_or_default();
        let mut parts = name.split('_');
        let _ = parts.next();
        let k = parts.next().unwrap_or("");
        let slot: usize = parts
            .next()
            .and_then(|v| v.parse().ok())
            .unwrap_or(usize::MAX);
        let this = ctx.arg_u32(0)?;
        if this == 0
            || ctx
                .cpu
                .check_guest_access(this, 12, pocket_cpu::Prot::READ)
                .is_err()
        {
            return Ok(DispatchOutcome::ReturnedR0(0x80004003));
        }
        let id = root(ctx, this)?;
        let mut movies = registry.lock().unwrap();
        let Some(m) = movies.get_mut(&id) else {
            return Ok(DispatchOutcome::ReturnedR0(0x80004003));
        };
        if matches!(k, "enum" | "decoder") && !m.objects.values().any(|pair| pair.0 == this) {
            return Ok(DispatchOutcome::ReturnedR0(0x80004003));
        }
        if slot == 0 {
            if let Some(code) = enumeration::query(ctx, id, this, k)? {
                return Ok(DispatchOutcome::ReturnedR0(code));
            }
            let iid = ctx.arg_u32(1)?;
            let out = ctx.arg_u32(2)?;
            if out == 0
                || ctx
                    .cpu
                    .check_guest_access(out, 4, pocket_cpu::Prot::WRITE)
                    .is_err()
                || ctx
                    .cpu
                    .check_guest_access(iid, 16, pocket_cpu::Prot::READ)
                    .is_err()
            {
                return Ok(DispatchOutcome::ReturnedR0(0x80004003));
            }
            ctx.cpu.write_mem(out, &0u32.to_le_bytes())?;
            let bytes = ctx.cpu.read_mem(iid, 16)?;
            let Some(k) = kind(&bytes) else {
                return Ok(DispatchOutcome::ReturnedR0(0x80004002));
            };
            // The native player uses QI to select its audio/video setup path.
            // A loaded audio-only stream must not advertise a video renderer.
            if matches!(k, "video" | "window") && m.path.is_some() && m.info.width == 0 {
                return Ok(DispatchOutcome::ReturnedR0(0x80004002));
            }
            let pair = if let Some(p) = m.objects.get(k) {
                *p
            } else {
                if m.objects.len() >= enumeration::MAX_OBJECTS {
                    return Ok(DispatchOutcome::ReturnedR0(0x8007000e));
                }
                let Some(pair) = allocate(ctx, id, k)? else {
                    return Ok(DispatchOutcome::ReturnedR0(0x8007000e));
                };
                m.objects.insert(k.into(), pair);
                pair
            };
            let refs = ctx.cpu.read_u32_le(id + 4)?.saturating_add(1);
            ctx.cpu.write_mem(id + 4, &refs.to_le_bytes())?;
            ctx.cpu.write_mem(out, &pair.0.to_le_bytes())?;
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        if slot == 1 || slot == 2 {
            let refs = ctx.cpu.read_u32_le(id + 4)?;
            let refs = if slot == 1 {
                refs.saturating_add(1)
            } else {
                refs.saturating_sub(1)
            };
            ctx.cpu.write_mem(id + 4, &refs.to_le_bytes())?;
            let result = if k == "enum" {
                let own = ctx.cpu.read_u32_le(this + 4)?;
                let own = if slot == 1 {
                    own.saturating_add(1)
                } else {
                    own.saturating_sub(1)
                };
                ctx.cpu.write_mem(this + 4, &own.to_le_bytes())?;
                if own == 0 {
                    if let Some((object, table)) = m.objects.remove(&enumeration::enum_key(this)) {
                        ctx.kernel.heap.free(object);
                        ctx.kernel.heap.free(table);
                    }
                }
                own
            } else {
                refs
            };
            if refs == 0 {
                ctx.kernel.audio.detach_mas_stream(id);
                let mut m = movies.remove(&id).unwrap();
                m.release_objects(&mut ctx.kernel.heap);
            }
            return Ok(DispatchOutcome::ReturnedR0(result));
        }
        if let Some(code) = enumeration::method(ctx, id, m, this, k, slot)? {
            return Ok(DispatchOutcome::ReturnedR0(code));
        }
        let k = if k == "decoder" { "filter" } else { k };
        // IMediaEventEx inherits all IMediaEvent slots. Keep its own vtable and
        // IID for QueryInterface, but share the graph's event queue and state.
        let k = if k == "eventex" { "event" } else { k };
        let mut result = 0;
        match (k, slot) {
            ("graph", 13) => {
                let p = ctx.arg_u32(1)?;
                if p == 0 {
                    return Ok(DispatchOutcome::ReturnedR0(0x80004003));
                }
                if ctx.arg_u32(2)? != 0 {
                    return Ok(DispatchOutcome::ReturnedR0(0x80070057));
                }
                let path = read_path(ctx, p)?;
                let Some(host) = ctx.kernel.vfs.resolve(&path) else {
                    return Ok(DispatchOutcome::ReturnedR0(0x80070002));
                };
                if !host.is_file() {
                    return Ok(DispatchOutcome::ReturnedR0(0x80070002));
                }
                match decode(host.clone(), 0.0, f64::MAX) {
                    Ok((rx, info, cancel, worker)) => {
                        m.cancel_decode();
                        m.path = Some(host);
                        m.guest_path = Some(path.clone());
                        m.info = info;
                        m.offset = 0.0;
                        m.stop = info.duration;
                        m.cancel = Some(cancel);
                        m.worker = Some(worker);
                        ctx.kernel.audio.stop_mas_stream(id);
                        m.completion_waits.clear();
                        m.playing = false;
                        m.is_paused = false;
                        m.receiver = Some(rx);
                        m.frame = None;
                        m.pending = None;
                        m.frame_number = 0;
                        m.frame_ready_sent = false;
                        m.frame_ready_pending = false;
                        m.ended = false;
                        m.completed = false;
                        m.completion_code = 1;
                        m.start = None;
                        m.paused = Duration::ZERO;
                        m.audio = None;
                        m.audio_queued = false;
                        m.audio_end = 0;
                        log::info!(
                        "DirectShow RenderFile({path:?}): statically linked FFmpeg decoder started"
                    );
                    }
                    Err(e) => {
                        log::warn!("DirectShow native decoder unavailable: {e}");
                        result = 0x80004001;
                    }
                }
            }
            ("control", 7) | ("filter", 6) => {
                if m.receiver.is_none() {
                    let code = restart(ctx.kernel, id, m, m.position(), m.stop)?;
                    if code != 0 {
                        return Ok(DispatchOutcome::ReturnedR0(code));
                    }
                }
                if !m.playing {
                    auto_show(m);
                }
                m.playing = true;
                m.is_paused = false;
                ctx.kernel.audio.pause_mas_stream(id, false);
                if m.frame.is_some() && m.start.is_none() {
                    m.start = Some(Instant::now());
                }
            }
            ("control", 8) | ("filter", 5) => {
                if !m.is_paused {
                    auto_show(m);
                }
                m.is_paused = true;
                m.paused = elapsed(m);
                m.start = None;
                m.playing = false;
                ctx.kernel.audio.pause_mas_stream(id, true);
            }
            ("control", 9) | ("filter", 4) => {
                m.completion_waits.clear();
                m.playing = false;
                m.is_paused = false;
                m.completed = false;
                m.paused = elapsed(m);
                m.start = None;
                m.cancel_decode();
                m.frame = None;
                m.pending = None;
                ctx.kernel.audio.stop_mas_stream(id);
            }
            ("control", 15) => {
                // StopWhenReady prerolls the same decoder, then retains its first
                // image without advancing the clock or submitting sound. Yield
                // through the existing guest call until the bounded worker is ready.
                if m.path.is_none() {
                    return Ok(DispatchOutcome::ReturnedR0(0x80040227));
                }
                let thread = ctx.kernel.current_thread;
                if !m.is_paused {
                    m.paused = elapsed(m);
                    m.start = None;
                    m.playing = false;
                    m.is_paused = true;
                    ctx.kernel.audio.pause_mas_stream(id, true);
                }
                if m.receiver.is_none() && !m.ended && m.frame.is_none() {
                    let code = restart(ctx.kernel, id, m, m.position(), m.stop)?;
                    if code != 0 {
                        return Ok(DispatchOutcome::ReturnedR0(code));
                    }
                }
                update_with_preroll(ctx, id, m, true)?;
                if m.frame.is_none() && !m.ended {
                    let started = *m
                        .completion_waits
                        .entry(thread)
                        .or_insert_with(Instant::now);
                    if started.elapsed() < Duration::from_secs(30) {
                        return Ok(DispatchOutcome::JumpTo(ctx.thunk.thunk_va));
                    }
                    result = 0x80004004;
                } else if m.completion_code == 3 && m.completed {
                    result = 0x80004005;
                }
                m.completion_waits.remove(&thread);
                m.is_paused = false;
                m.playing = false;
                m.start = None;
                m.cancel_decode();
                ctx.kernel.audio.stop_mas_stream(id);
            }
            ("control", 10) | ("filter", 7) => {
                let p = ctx.arg_u32(2)?;
                if p != 0 {
                    ctx.cpu.write_mem(
                        p,
                        &(if m.playing {
                            2u32
                        } else if m.is_paused {
                            1
                        } else {
                            0
                        })
                        .to_le_bytes(),
                    )?;
                }
            }
            ("sink", 3) => result = events::notify(ctx, m)?,
            ("event", 8) => {
                let outputs = [ctx.arg_u32(1)?, ctx.arg_u32(2)?, ctx.arg_u32(3)?];
                if outputs.iter().any(|&p| {
                    p == 0
                        || ctx
                            .cpu
                            .check_guest_access(p, 4, pocket_cpu::Prot::WRITE)
                            .is_err()
                }) {
                    return Ok(DispatchOutcome::ReturnedR0(0x80004003));
                }
                update(ctx, id, m)?;
                if events::receive(ctx, m)? {
                    return Ok(DispatchOutcome::ReturnedR0(0));
                }
                if m.frame_ready_pending {
                    for (p, v) in [
                        (ctx.arg_u32(1)?, 0x49u32),
                        (ctx.arg_u32(2)?, 0),
                        (ctx.arg_u32(3)?, 0),
                    ] {
                        if p != 0 {
                            ctx.cpu.write_mem(p, &v.to_le_bytes())?;
                        }
                    }
                    m.frame_ready_pending = false;
                } else if m.completed {
                    for (p, v) in [
                        (ctx.arg_u32(1)?, m.completion_code),
                        (
                            ctx.arg_u32(2)?,
                            if m.completion_code == 3 {
                                0x80004005
                            } else {
                                0
                            },
                        ),
                        (ctx.arg_u32(3)?, 0),
                    ] {
                        if p != 0 {
                            ctx.cpu.write_mem(p, &v.to_le_bytes())?;
                        }
                    }
                    m.completed = false;
                } else {
                    result = 0x80004004;
                }
            }
            ("event", 9) => {
                let timeout = ctx.arg_u32(1)?;
                let p = ctx.arg_u32(2)?;
                if p == 0 {
                    return Ok(DispatchOutcome::ReturnedR0(0x80004003));
                }
                // WinCE specifies zero when the wait times out. Colors inspects
                // this output even on E_ABORT; stale stack data skips its intro.
                ctx.cpu.write_mem(p, &0u32.to_le_bytes())?;
                update(ctx, id, m)?;
                let thread = ctx.kernel.current_thread;
                if m.completed {
                    m.completion_waits.remove(&thread);
                    ctx.cpu.write_mem(p, &m.completion_code.to_le_bytes())?;
                } else if !m.playing {
                    m.completion_waits.remove(&thread);
                    result = 0x80040227; // VFW_E_WRONG_STATE
                } else {
                    let started = *m
                        .completion_waits
                        .entry(thread)
                        .or_insert_with(Instant::now);
                    if timeout != 0
                        && (timeout == u32::MAX
                            || started.elapsed() < Duration::from_millis(u64::from(timeout)))
                    {
                        // Re-enter with unchanged guest registers. Let the run loop
                        // present frames between slices instead of blocking the host.
                        return Ok(DispatchOutcome::JumpTo(ctx.thunk.thunk_va));
                    }
                    m.completion_waits.remove(&thread);
                    result = 0x80004004;
                }
            }
            ("event", 12) => {}
            ("event", 13) => {
                m.notify = ctx.arg_u32(1)?;
                m.notify_msg = ctx.arg_u32(2)?;
                m.notify_param = ctx.arg_u32(3)?;
            }
            ("event", 14) => {
                let flags = ctx.arg_u32(1)?;
                if flags > 1 {
                    result = 0x80070057;
                }
                // Only AM_MEDIAEVENT_NONOTIFY.
                else {
                    m.notify_flags = flags;
                }
            }
            ("event", 15) => {
                let p = ctx.arg_u32(1)?;
                if p == 0 {
                    result = 0x80004003;
                } else {
                    ctx.cpu.write_mem(p, &m.notify_flags.to_le_bytes())?;
                }
            }
            ("audio", 7..=10) => result = audio::control(ctx, id, m, slot)?,
            ("seeking", _) | ("position", _) | ("video", _) | ("window", _) => {
                result = extended(ctx, id, m, k, slot)?;
            }
            ("filter", 9) => {}
            _ => {
                log::debug!("DirectShow unsupported {k} slot {slot}");
                result = 0x80004001;
            }
        }
        Ok(DispatchOutcome::ReturnedR0(result))
    })
}
pub(crate) struct SuspendedMovies {
    movies: HashMap<u32, Movie>,
    at: Instant,
}
pub(crate) fn suspend_at(at: Instant) -> SuspendedMovies {
    MOVIES.with(|registry| SuspendedMovies {
        movies: std::mem::take(&mut *registry.lock().unwrap()),
        at,
    })
}
pub(crate) fn resume_at(mut saved: SuspendedMovies, at: Instant) {
    MOVIES.with(|registry| {
        let duration = at.saturating_duration_since(saved.at);
        for movie in saved.movies.values_mut() {
            if let Some(start) = movie.start.as_mut() {
                *start += duration;
            }
            for start in movie.completion_waits.values_mut() {
                *start += duration;
            }
        }
        *registry.lock().unwrap() = saved.movies;
    })
}

pub(crate) fn reset() {
    MOVIES.with(|registry| {
        registry.lock().unwrap().clear();
    })
}
// Serialize tests that also exercise shared COM test infrastructure.
#[cfg(test)]
pub(crate) static TEST_GRAPH_GATE: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    #[test]
    fn windowed_video_is_recomposed_after_a_guest_repaint() {
        use super::*;
        use pocket_cpu::stub::StubCpu;

        let mut cpu = StubCpu::new();
        let mut kernel = crate::gx::tests::fresh_kernel();
        kernel.framebuffer.resize(4, 3);
        let mut movie = Movie::new();
        movie.info.width = 2;
        movie.info.height = 2;
        movie.window = [1, 0, 2, 2];
        movie.frame = Some(vec![0xff; 8]);
        let id = 1;
        MOVIES.with(|registry| registry.lock().unwrap().insert(id, movie));
        finish_presentation(&mut cpu, &mut kernel).unwrap();
        let stamp = kernel.framebuffer.frame_counter;
        // The window compositor can touch the CPU image without changing
        // the frame counter, since an overlay does not announce a new frame.
        kernel.framebuffer.cpu_mut().unwrap().pixels.fill(0);
        assert_eq!(kernel.framebuffer.frame_counter, stamp);
        finish_presentation(&mut cpu, &mut kernel).unwrap();
        let pixels = &kernel.framebuffer.cpu().unwrap().pixels;
        assert_eq!(&pixels[..8], &[0, 0, 0xff, 0xff, 0xff, 0xff, 0, 0]);
        assert!(pixels[16..].iter().all(|&value| value == 0));

        let popup = 0xdead1000;
        kernel.active_window = popup;
        kernel.window_styles.insert(popup, (0x1000_0000, 8));
        kernel.window_rects.insert(popup, (2, 0, 2, 1));
        kernel.framebuffer.cpu_mut().unwrap().pixels[4..8].fill(0x55);
        finish_presentation(&mut cpu, &mut kernel).unwrap();
        let pixels = &kernel.framebuffer.cpu().unwrap().pixels;
        assert_eq!(&pixels[..8], &[0, 0, 0xff, 0xff, 0x55, 0x55, 0x55, 0x55]);
        assert_eq!(&pixels[8..16], &[0, 0, 0xff, 0xff, 0xff, 0xff, 0, 0]);

        kernel.window_visibility.insert(popup, false);
        finish_presentation(&mut cpu, &mut kernel).unwrap();
        let pixels = &kernel.framebuffer.cpu().unwrap().pixels;
        assert_eq!(&pixels[2..6], &[0xff; 4]);
        reset();
    }

    #[test]
    fn system_player_captures_gizmondo_transport_buttons() {
        use pocket_kernel::InputEvent::{KeyDown, KeyUp};
        use SystemMediaCommand::*;
        let mut input = SystemMediaInput::default();
        let mut commands = Vec::new();
        for (vk, command) in [
            (0x11, Stop),
            (0x10, Rewind),
            (0x20, Forward),
            (0x0d, TogglePause),
        ] {
            assert!(!input.capture(KeyDown { vk }, false, &mut commands));
            assert!(input.capture(KeyDown { vk }, true, &mut commands));
            assert!(input.capture(KeyUp { vk }, true, &mut commands));
            assert_eq!(commands.pop(), Some(command));
        }
        assert!(input.capture(KeyDown { vk: 0x11 }, true, &mut commands));
        assert!(input.capture(KeyUp { vk: 0x11 }, false, &mut commands));
        assert!(commands.is_empty());
    }

    #[test]
    fn system_player_pause_resume_and_stop_preserve_guest_graph() {
        let mut kernel = crate::gx::tests::fresh_kernel();
        let mut movie = Movie::new();
        movie.path = Some("sample.wmv".into());
        movie.info.width = 2;
        movie.info.duration = 10.0;
        movie.stop = 10.0;
        movie.start = Some(Instant::now() - Duration::from_secs(2));
        movie.playing = true;
        movie.frame = Some(vec![0; 8]);
        MOVIES.with(|registry| {
            let mut movies = registry.lock().unwrap();
            movies.insert(SYSTEM_PLAYER, movie);
            movies.insert(1, Movie::new());
        });
        let frame =
            pocket_kernel::Framebuffer::new(kernel.framebuffer.width, kernel.framebuffer.height);
        kernel.framebuffer.replace_system_video(Some(frame));

        system_media_command(&mut kernel, SystemMediaCommand::TogglePause);
        let paused = system_media_status().unwrap();
        assert!(paused.paused);
        assert!(paused.position() >= 2.0);
        assert_eq!(paused.position(), system_media_status().unwrap().position());
        assert!(kernel.framebuffer.has_system_video());

        system_media_command(&mut kernel, SystemMediaCommand::TogglePause);
        let resumed = system_media_status().unwrap();
        assert!(!resumed.paused);
        assert!(resumed.position() >= paused.position());

        system_media_command(&mut kernel, SystemMediaCommand::Stop);
        assert!(system_media_status().is_none());
        assert!(!kernel.framebuffer.has_system_video());
        MOVIES.with(|registry| assert!(registry.lock().unwrap().contains_key(&1)));
        reset();
    }

    #[test]
    fn launcher_preview_survives_swaps_between_video_frames() {
        MOVIES.with(|registry| {
            let _graph_gate = TEST_GRAPH_GATE.lock().unwrap_or_else(|e| e.into_inner());
            reset();
            let mut cpu = StubCpu::new();
            let mut kernel = crate::gx::tests::fresh_kernel();
            let t = thunk("eglSwapBuffers");
            kernel.framebuffer.resize(320, 240);
            let mut movie = Movie::new();
            movie.playing = true;
            movie.info.width = 2;
            movie.info.height = 2;
            // Exact miniature rectangle used by the attached launcher.
            movie.window = [844, 40, 101, 82];
            movie.pending = Some(vec![0xff; 8]);
            movie.notify = 10;
            movie.notify_msg = 20;
            registry.lock().unwrap().insert(1, movie);
            let mut ctx = CallCtx {
                cpu: &mut cpu,
                kernel: &mut kernel,
                thunk: &t,
            };
            service(&mut ctx).unwrap();
            {
                let mut movies = registry.lock().unwrap();
                let movie = movies.get_mut(&1).unwrap();
                assert!(
                    movie.frame_ready_pending,
                    "off-screen decoding must announce readiness"
                );
                assert_eq!(ctx.kernel.posted_messages.len(), 1);
                // The launcher handles EC_VIDEOFRAMEREADY by moving its window.
                movie.frame_ready_pending = false;
                movie.window = [204, 40, 101, 82];
            }
            for _ in 0..3 {
                // The message pump may already have presented this video frame.
                service(&mut ctx).unwrap();
                crate::gles::egl_swap_buffers(&mut ctx).unwrap();
                let pixel = ((80 * ctx.kernel.framebuffer.width + 250) * 2) as usize;
                assert_eq!(
                    &ctx.kernel.framebuffer.resident_cpu().unwrap().pixels[pixel..pixel + 2],
                    &[0xff, 0xff]
                );
            }
            reset();
        })
    }
    #[test]
    fn directshow_suspension_restores_graph_and_freezes_movie_clock() {
        MOVIES.with(|registry| {
            let _graph_gate = TEST_GRAPH_GATE.lock().unwrap_or_else(|e| e.into_inner());
            reset();
            let mut movie = Movie::new();
            movie.playing = true;
            movie.start = Some(Instant::now() - Duration::from_secs(2));
            registry.lock().unwrap().insert(0x50001100, movie);
            let mut saved = suspend_at(Instant::now());
            assert!(registry.lock().unwrap().is_empty());
            // Simulate a long child lifetime without slowing the test.
            saved.at -= Duration::from_secs(30);
            for movie in saved.movies.values_mut() {
                movie.start = movie.start.map(|start| start - Duration::from_secs(30));
            }
            registry.lock().unwrap().insert(0x50001100, Movie::new());
            reset(); // Child Emulator Drop must not erase the detached parent.
            resume_at(saved, Instant::now());
            let movies = registry.lock().unwrap();
            let parent = movies.get(&0x50001100).unwrap();
            assert!(parent.playing);
            assert!(elapsed(parent) >= Duration::from_secs(2));
            assert!(elapsed(parent) < Duration::from_secs(3));
            drop(movies);
            reset();
        })
    }
    use super::*;
    use pocket_cpu::{regs::ArmReg, stub::StubCpu, Cpu, Prot};
    use pocket_kernel::{KernelState, Thunk};
    use pocket_pe::ImportBinding;
    fn thunk(name: &str) -> Thunk {
        Thunk {
            thunk_va: 0x70000000,
            iat_va: 0x20000,
            dll: "ole32.dll".into(),
            binding: ImportBinding::Name(name.into()),
            friendly_name: Some(name.into()),
        }
    }
    fn call(
        cpu: &mut StubCpu,
        kernel: &mut KernelState,
        name: &str,
        args: [u32; 3],
    ) -> DispatchOutcome {
        for (reg, value) in [ArmReg::R0, ArmReg::R1, ArmReg::R2].into_iter().zip(args) {
            cpu.write_reg(reg, value).unwrap();
        }
        let t = thunk(name);
        method(&mut CallCtx {
            cpu,
            kernel,
            thunk: &t,
        })
        .unwrap()
    }
    #[test]
    fn autoshow_reveals_prepared_video_but_respects_disabled_and_live_hidden_windows() {
        MOVIES.with(|registry| {
            let _graph_gate = TEST_GRAPH_GATE.lock().unwrap_or_else(|e| e.into_inner());
            for enabled in [true, false] {
                reset();
                let mut cpu = StubCpu::new();
                cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
                    .unwrap();
                cpu.write_mem(0x1008, &1u32.to_le_bytes()).unwrap();
                let mut kernel = crate::gx::tests::fresh_kernel();
                kernel.framebuffer.resize(2, 2);
                kernel.framebuffer.cpu_mut().unwrap().pixels.fill(0x55);
                let mut movie = Movie::new();
                movie.info.width = 2;
                movie.info.height = 2;
                movie.window_properties[13] = if enabled { u32::MAX } else { 0 };
                let (_sender, receiver) = mpsc::sync_channel(1);
                movie.receiver = Some(receiver);
                movie.pending = Some(vec![0xff; 8]);
                registry.lock().unwrap().insert(1, movie);
                call(&mut cpu, &mut kernel, "ds_window_19", [0x1000, 0, 0]);
                assert!(!registry.lock().unwrap()[&1].visible);
                call(&mut cpu, &mut kernel, "ds_control_7", [0x1000, 0, 0]);
                assert_eq!(registry.lock().unwrap()[&1].visible, enabled);
                let t = thunk("Sleep");
                service(&mut CallCtx {
                    cpu: &mut cpu,
                    kernel: &mut kernel,
                    thunk: &t,
                })
                .unwrap();
                assert_eq!(
                    kernel.framebuffer.resident_cpu().unwrap().pixels,
                    vec![if enabled { 0xff } else { 0x55 }; 8]
                );
                // Repeating Run is not a state transition and must not undo an
                // explicit hide made while playback is already running.
                call(&mut cpu, &mut kernel, "ds_window_19", [0x1000, 0, 0]);
                call(&mut cpu, &mut kernel, "ds_control_7", [0x1000, 0, 0]);
                assert!(!registry.lock().unwrap()[&1].visible);
                call(&mut cpu, &mut kernel, "ds_control_8", [0x1000, 0, 0]);
                assert_eq!(registry.lock().unwrap()[&1].visible, enabled);
            }
            reset();
        })
    }

    #[test]
    fn stop_when_ready_prerolls_without_running_clock_or_audio_and_retains_the_picture() {
        let _gate = TEST_GRAPH_GATE.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        let mut cpu = StubCpu::new();
        cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
            .unwrap();
        cpu.write_mem(0x1008, &1u32.to_le_bytes()).unwrap();
        let mut k = crate::gx::tests::fresh_kernel();
        let mut movie = Movie::new();
        movie.path = Some("preroll-fixture".into());
        movie.info.width = 2;
        movie.info.height = 2;
        movie.pending = Some(vec![0x55; 8]);
        let (sender, receiver) = mpsc::sync_channel(1);
        movie.receiver = Some(receiver);
        MOVIES.with(|r| r.lock().unwrap().insert(1, movie));
        // A normal guest Pause keeps its previous behavior; only the explicit
        // StopWhenReady request is allowed to consume a preroll picture here.
        call(&mut cpu, &mut k, "ds_control_8", [0x1000, 0, 0]);
        let t = thunk("Sleep");
        service(&mut CallCtx {
            cpu: &mut cpu,
            kernel: &mut k,
            thunk: &t,
        })
        .unwrap();
        MOVIES.with(|r| assert!(r.lock().unwrap()[&1].frame.is_none()));
        assert!(matches!(
            call(&mut cpu, &mut k, "ds_control_15", [0x1000, 0, 0]),
            DispatchOutcome::ReturnedR0(0)
        ));
        MOVIES.with(|r| {
            let r = r.lock().unwrap();
            let m = &r[&1];
            assert_eq!(m.frame.as_deref(), Some([0x55; 8].as_slice()));
            assert!(!m.playing && !m.is_paused && m.start.is_none());
            assert!(!m.audio_queued);
            assert!(m.receiver.is_none() && m.completion_waits.is_empty());
        });
        assert!(sender.send(Packet::End).is_err());
        assert!(matches!(
            call(&mut cpu, &mut k, "ds_control_10", [0x1000, 0, 0x1100]),
            DispatchOutcome::ReturnedR0(0)
        ));
        assert_eq!(cpu.read_u32_le(0x1100).unwrap(), 0);
        reset();
    }
    #[test]
    fn directshow_graph_identity_interfaces_and_reference_lifetime() {
        MOVIES.with(|registry| {
            let _graph_gate = TEST_GRAPH_GATE.lock().unwrap_or_else(|e| e.into_inner());
            let mut cpu = StubCpu::new();
            let mut kernel = crate::gx::tests::fresh_kernel();
            cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
                .unwrap();
            cpu.map_region(0x50000000, 0x10000, Prot::READ | Prot::WRITE)
                .unwrap();
            let e = kernel
                .dynamic_exports
                .entry(pocket_kernel::OLE32_MODULE_HANDLE)
                .or_default();
            let mut address = 0x70001000;
            for (k, _, slots) in KINDS {
                for slot in 0..slots {
                    e.insert(format!("ds_{k}_{slot}"), address);
                    address += 16;
                }
            }
            let mut iid = [0u8; 16];
            iid[..4].copy_from_slice(&0x56a868a9u32.to_le_bytes());
            iid[4..].copy_from_slice(&TAIL);
            let t = thunk("CoCreateInstance");
            assert_eq!(
                create(
                    &mut CallCtx {
                        cpu: &mut cpu,
                        kernel: &mut kernel,
                        thunk: &t
                    },
                    &iid,
                    0x1000
                )
                .unwrap(),
                DispatchOutcome::ReturnedR0(0)
            );
            let object = cpu.read_u32_le(0x1000).unwrap();
            let table = cpu.read_u32_le(object).unwrap();
            assert_eq!(cpu.read_u32_le(table + 0x34).unwrap(), 0x70001000 + 13 * 16);
            let mut control = iid;
            control[..4].copy_from_slice(&0x56a868b1u32.to_le_bytes());
            cpu.write_mem(0x1100, &control).unwrap();
            assert_eq!(
                call(
                    &mut cpu,
                    &mut kernel,
                    "ds_graph_0",
                    [object, 0x1100, 0x1200]
                ),
                DispatchOutcome::ReturnedR0(0)
            );
            let child = cpu.read_u32_le(0x1200).unwrap();
            assert_ne!(child, object);
            assert_eq!(cpu.read_u32_le(child + 8).unwrap(), object);
            cpu.write_mem(0x1100, &UNKNOWN).unwrap();
            assert_eq!(
                call(
                    &mut cpu,
                    &mut kernel,
                    "ds_control_0",
                    [child, 0x1100, 0x1200]
                ),
                DispatchOutcome::ReturnedR0(0)
            );
            assert_eq!(cpu.read_u32_le(0x1200).unwrap(), object);
            // Jump requests IMediaEventEx during startup and checks the HRESULT.
            // Both event IIDs share IUnknown identity and inherited event state.
            let mut eventex = iid;
            eventex[..4].copy_from_slice(&0x56a868c0u32.to_le_bytes());
            cpu.write_mem(0x1100, &eventex).unwrap();
            assert_eq!(
                call(
                    &mut cpu,
                    &mut kernel,
                    "ds_graph_0",
                    [object, 0x1100, 0x1200]
                ),
                DispatchOutcome::ReturnedR0(0)
            );
            let extended = cpu.read_u32_le(0x1200).unwrap();
            assert_ne!(extended, object);
            let extended_table = cpu.read_u32_le(extended).unwrap();
            assert_eq!(
                cpu.read_u32_le(extended_table + 13 * 4).unwrap(),
                kernel.dynamic_exports[&pocket_kernel::OLE32_MODULE_HANDLE]["ds_eventex_13"]
            );
            cpu.write_mem(0x1100, &UNKNOWN).unwrap();
            assert_eq!(
                call(
                    &mut cpu,
                    &mut kernel,
                    "ds_eventex_0",
                    [extended, 0x1100, 0x1200]
                ),
                DispatchOutcome::ReturnedR0(0)
            );
            assert_eq!(cpu.read_u32_le(0x1200).unwrap(), object);
            assert_eq!(
                call(&mut cpu, &mut kernel, "ds_graph_2", [object, 0, 0]),
                DispatchOutcome::ReturnedR0(4)
            );
            let mut event = iid;
            event[..4].copy_from_slice(&0x56a868b6u32.to_le_bytes());
            cpu.write_mem(0x1100, &event).unwrap();
            assert_eq!(
                call(
                    &mut cpu,
                    &mut kernel,
                    "ds_eventex_0",
                    [extended, 0x1100, 0x1200]
                ),
                DispatchOutcome::ReturnedR0(0)
            );
            let base_event = cpu.read_u32_le(0x1200).unwrap();
            assert_ne!(base_event, extended);
            cpu.write_reg(ArmReg::R3, 0xab).unwrap();
            assert_eq!(
                call(
                    &mut cpu,
                    &mut kernel,
                    "ds_eventex_13",
                    [extended, 0xdead0001, 0x400]
                ),
                DispatchOutcome::ReturnedR0(0)
            );
            assert_eq!(
                call(&mut cpu, &mut kernel, "ds_eventex_14", [extended, 1, 0]),
                DispatchOutcome::ReturnedR0(0)
            );
            assert_eq!(
                call(
                    &mut cpu,
                    &mut kernel,
                    "ds_eventex_15",
                    [extended, 0x1200, 0]
                ),
                DispatchOutcome::ReturnedR0(0)
            );
            assert_eq!(cpu.read_u32_le(0x1200).unwrap(), 1);
            assert_eq!(
                call(&mut cpu, &mut kernel, "ds_eventex_14", [extended, 2, 0]),
                DispatchOutcome::ReturnedR0(0x80070057)
            );
            assert_eq!(
                call(&mut cpu, &mut kernel, "ds_eventex_15", [extended, 0, 0]),
                DispatchOutcome::ReturnedR0(0x80004003)
            );
            assert_eq!(
                call(&mut cpu, &mut kernel, "ds_event_2", [base_event, 0, 0]),
                DispatchOutcome::ReturnedR0(4)
            );
            assert_eq!(
                call(&mut cpu, &mut kernel, "ds_eventex_2", [extended, 0, 0]),
                DispatchOutcome::ReturnedR0(3)
            );
            // A real decoder EOF and expired frame presentation time produce
            // exactly one completion event, independently of decoder speed.
            let (tx, rx) = mpsc::sync_channel(3);
            {
                let mut movies = registry.lock().unwrap();
                let movie = movies.get_mut(&object).unwrap();
                movie.receiver = Some(rx);
                movie.playing = true;
            }
            // A pending wait must overwrite a nonzero caller value, including
            // a finite timeout (which re-enters without clobbering arguments).
            cpu.write_mem(0x1200, &0xdeadbeefu32.to_le_bytes()).unwrap();
            assert_eq!(
                call(&mut cpu, &mut kernel, "ds_event_9", [object, 50, 0x1200]),
                DispatchOutcome::JumpTo(0x70000000)
            );
            assert_eq!(cpu.read_u32_le(0x1200).unwrap(), 0);
            {
                registry
                    .lock()
                    .unwrap()
                    .get_mut(&object)
                    .unwrap()
                    .completion_waits
                    .insert(0, Instant::now() - Duration::from_secs(1));
            }
            assert_eq!(
                call(&mut cpu, &mut kernel, "ds_event_9", [object, 50, 0x1200]),
                DispatchOutcome::ReturnedR0(0x80004004)
            );
            assert_eq!(cpu.read_u32_le(0x1200).unwrap(), 0);
            assert_eq!(
                call(&mut cpu, &mut kernel, "ds_event_9", [object, 0, 0]),
                DispatchOutcome::ReturnedR0(0x80004003)
            );
            assert_eq!(
                call(&mut cpu, &mut kernel, "ds_filter_7", [object, 50, 0x1200]),
                DispatchOutcome::ReturnedR0(0)
            );
            assert_eq!(cpu.read_u32_le(0x1200).unwrap(), 2);
            tx.send(Packet::Frame(vec![
                0;
                kernel
                    .framebuffer
                    .resident_cpu()
                    .unwrap()
                    .pixels
                    .len()
            ]))
            .unwrap();
            tx.send(Packet::End).unwrap();
            {
                let mut movies = registry.lock().unwrap();
                let movie = movies.get_mut(&object).unwrap();
                movie.start = Some(Instant::now() - Duration::from_secs(1));
            }
            assert_eq!(
                call(&mut cpu, &mut kernel, "ds_event_9", [object, 0, 0x1200]),
                DispatchOutcome::ReturnedR0(0)
            );
            assert_eq!(cpu.read_u32_le(0x1200).unwrap(), 1);
            assert!(kernel.posted_messages.is_empty()); // NONOTIFY does not suppress polling.
            cpu.write_reg(ArmReg::R3, 0x1300).unwrap();
            assert_eq!(
                call(
                    &mut cpu,
                    &mut kernel,
                    "ds_event_8",
                    [object, 0x1200, 0x1240]
                ),
                DispatchOutcome::ReturnedR0(0)
            );
            assert_eq!(cpu.read_u32_le(0x1200).unwrap(), 0x49);
            assert_eq!(cpu.read_u32_le(0x1240).unwrap(), 0);
            assert_eq!(cpu.read_u32_le(0x1300).unwrap(), 0);
            assert_eq!(
                call(
                    &mut cpu,
                    &mut kernel,
                    "ds_event_8",
                    [object, 0x1200, 0x1240]
                ),
                DispatchOutcome::ReturnedR0(0)
            );
            assert_eq!(cpu.read_u32_le(0x1200).unwrap(), 1);
            assert_eq!(
                call(
                    &mut cpu,
                    &mut kernel,
                    "ds_event_8",
                    [object, 0x1200, 0x1240]
                ),
                DispatchOutcome::ReturnedR0(0x80004004)
            );
            assert_eq!(
                call(&mut cpu, &mut kernel, "ds_graph_2", [object, 0, 0]),
                DispatchOutcome::ReturnedR0(2)
            );
            assert_eq!(
                call(&mut cpu, &mut kernel, "ds_control_2", [child, 0, 0]),
                DispatchOutcome::ReturnedR0(1)
            );
            assert_eq!(
                call(&mut cpu, &mut kernel, "ds_graph_2", [object, 0, 0]),
                DispatchOutcome::ReturnedR0(0)
            );
            assert!(!registry.lock().unwrap().contains_key(&object));
        })
    }
}
#[cfg(all(test, feature = "video-static"))]
mod decoder_tests {
    use super::*;
    #[test]
    fn system_player_decodes_video_and_restores_guest_frame_on_stop() {
        let mut cpu = pocket_cpu::stub::StubCpu::new();
        let mut kernel = crate::gx::tests::fresh_kernel();
        kernel.vfs.mount(
            r"\Media",
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures"),
        );
        let thunk = pocket_kernel::Thunk {
            thunk_va: 0,
            dll: "coredll.dll".into(),
            iat_va: 0,
            binding: pocket_pe::ImportBinding::Name("ShellExecuteEx".into()),
            friendly_name: None,
        };
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        play_system_media(&mut ctx, r"\Media\seeking.wmv").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !ctx.kernel.framebuffer.has_system_video() {
            assert!(Instant::now() < deadline, "video did not produce a frame");
            service(&mut ctx).unwrap();
            std::thread::sleep(Duration::from_millis(1));
        }
        system_media_command(ctx.kernel, SystemMediaCommand::TogglePause);
        system_media_command(ctx.kernel, SystemMediaCommand::Forward);
        let at_end = system_media_status().unwrap();
        assert!(at_end.paused);
        assert_eq!(at_end.position(), at_end.duration);
        system_media_command(ctx.kernel, SystemMediaCommand::Rewind);
        let rewound = system_media_status().unwrap();
        assert!(rewound.paused);
        assert_eq!(rewound.position(), 0.0);
        system_media_command(ctx.kernel, SystemMediaCommand::Stop);
        assert!(!ctx.kernel.framebuffer.has_system_video());
        assert!(system_media_status().is_none());
    }

    #[test]
    fn native_seek_bounds_audio_and_video_and_can_restart_repeatedly() {
        let _graph_gate = TEST_GRAPH_GATE.lock().unwrap_or_else(|e| e.into_inner());
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/seeking.wmv");
        for _ in 0..5 {
            let (rx, info, cancel, worker) = decode(path.clone(), 0.75, 1.25).unwrap();
            assert_eq!((info.width, info.height), (96, 64));
            let mut frames = 0;
            let mut audio = 0;
            loop {
                match rx.recv_timeout(Duration::from_secs(5)).unwrap() {
                    Packet::Audio(samples) => audio = samples.len(),
                    Packet::Frame(frame) => {
                        assert_eq!(frame.len(), 96 * 64 * 2);
                        frames += 1;
                    }
                    Packet::End => break,
                    Packet::Error(e) => panic!("{e}"),
                }
            }
            assert!((12..=18).contains(&frames), "frames={frames}");
            assert_eq!(audio, 44100);
            cancel.store(true, Ordering::Release);
            drop(rx);
            worker.join().unwrap();
        }
    }
}
#[cfg(test)]
mod lifetime_tests {
    use super::*;
    use pocket_cpu::{regs::ArmReg, stub::StubCpu, Cpu, Prot};
    fn invoke(
        cpu: &mut StubCpu,
        k: &mut pocket_kernel::KernelState,
        name: &str,
        args: &[u32],
    ) -> DispatchOutcome {
        let mut d = WinCeDispatcher::new();
        crate::bluetooth::tests::call(cpu, k, &mut d, "ole32.dll", name, args)
    }
    #[test]
    fn all_sdk_interfaces_share_identity_and_release_across_100_graphs() {
        MOVIES.with(|registry| {
            let _graph_gate = TEST_GRAPH_GATE.lock().unwrap_or_else(|e| e.into_inner());
            reset();
            let (mut cpu, mut k, mut d) = crate::bluetooth::tests::setup();
            cpu.map_region(0x50000000, 65536, Prot::READ | Prot::WRITE)
                .unwrap();
            let exports = k
                .dynamic_exports
                .entry(pocket_kernel::OLE32_MODULE_HANDLE)
                .or_default();
            let mut address = 0x70001000;
            for (name, _, slots) in KINDS {
                for slot in 0..slots {
                    exports.insert(format!("ds_{name}_{slot}"), address);
                    address += 16;
                }
            }
            let mut iid = [0u8; 16];
            iid[..4].copy_from_slice(&0x56a868a9u32.to_le_bytes());
            iid[4..].copy_from_slice(&TAIL);
            cpu.write_mem(0x1500, &iid).unwrap();
            for index in 0..100 {
                let mut class = CLASS;
                if index % 2 == 1 {
                    class[0] = 0xb8;
                }
                cpu.write_mem(0x1400, &class).unwrap();
                assert_eq!(
                    crate::bluetooth::tests::call(
                        &mut cpu,
                        &mut k,
                        &mut d,
                        "ole32.dll",
                        "CoCreateInstance",
                        &[0x1400, 0, 1, 0x1500, 0x1100]
                    ),
                    DispatchOutcome::ReturnedR0(0)
                );
                let root = cpu.read_u32_le(0x1100).unwrap();
                for (name, id, _) in KINDS
                    .into_iter()
                    .filter(|(k, _, _)| !matches!(*k, "enum" | "decoder"))
                {
                    let mut requested = iid;
                    requested[..4].copy_from_slice(&id.to_le_bytes());
                    if name == "seeking" {
                        requested = [
                            0x80, 0x38, 0xb7, 0x36, 0xc8, 0xc2, 0xcf, 0x11, 0x8b, 0x46, 0, 0x80,
                            0x5f, 0x6c, 0xef, 0x60,
                        ];
                    }
                    cpu.write_mem(0x1200, &requested).unwrap();
                    assert_eq!(
                        crate::bluetooth::tests::call(
                            &mut cpu,
                            &mut k,
                            &mut d,
                            "ole32.dll",
                            "ds_graph_0",
                            &[root, 0x1200, 0x1300]
                        ),
                        DispatchOutcome::ReturnedR0(0)
                    );
                    let object = cpu.read_u32_le(0x1300).unwrap();
                    assert_eq!(cpu.read_u32_le(object + 8).unwrap(), root);
                    assert_eq!(
                        invoke(&mut cpu, &mut k, &format!("ds_{name}_2"), &[object]),
                        DispatchOutcome::ReturnedR0(1)
                    );
                }
                assert_eq!(
                    invoke(&mut cpu, &mut k, "ds_graph_2", &[root]),
                    DispatchOutcome::ReturnedR0(0)
                );
                assert!(registry.lock().unwrap().is_empty());
            }
            cpu.write_reg(ArmReg::R0, 0).unwrap();
            let mut bad = iid;
            bad[..4].copy_from_slice(&0x36b73880u32.to_le_bytes());
            assert_eq!(kind(&bad), None);
            reset();
        })
    }
}

#[cfg(test)]
mod session_cleanup_tests {
    use super::*;
    #[test]
    fn decoder_shutdown_disconnects_full_queue_and_joins() {
        let (tx, rx) = mpsc::sync_channel(1);
        tx.send(Packet::End).unwrap();
        let finished = Arc::new(AtomicBool::new(false));
        let flag = finished.clone();
        let worker = std::thread::spawn(move || {
            let _ = tx.send(Packet::End);
            flag.store(true, Ordering::Release);
        });
        let mut movie = Movie::new();
        movie.receiver = Some(rx);
        movie.worker = Some(worker);
        drop(movie);
        assert!(finished.load(Ordering::Acquire));
    }
    #[test]
    fn child_reset_does_not_destroy_parent_graphs() {
        reset();
        MOVIES.with(|r| {
            r.lock().unwrap().insert(42, Movie::new());
        });
        std::thread::spawn(|| {
            MOVIES.with(|r| assert!(r.lock().unwrap().is_empty()));
            MOVIES.with(|r| {
                r.lock().unwrap().insert(42, Movie::new());
            });
            reset();
        })
        .join()
        .unwrap();
        MOVIES.with(|r| assert!(r.lock().unwrap().contains_key(&42)));
        let parent = suspend_at(Instant::now());
        reset();
        resume_at(parent, Instant::now());
        MOVIES.with(|r| assert!(r.lock().unwrap().contains_key(&42)));
        reset();
    }
}

#[cfg(test)]
mod suspended_checkpoint_tests {
    use super::*;
    #[test]
    fn suspended_runtime_capture_freezes_media_time_and_resuspends_after_panic() {
        let _gate = TEST_GRAPH_GATE.lock().unwrap();
        reset();
        let at = Instant::now();
        let mut movie = Movie::new();
        movie.start = Some(at - std::time::Duration::from_secs(2));
        MOVIES.with(|registry| registry.lock().unwrap().insert(0x9900, movie));
        let mut saved = Some(crate::suspend_session_at(at));
        let boundary = at + std::time::Duration::from_secs(60);
        crate::SuspendedSession::with_current_at(&mut saved, boundary, || {
            MOVIES.with(|registry| {
                let start = registry.lock().unwrap()[&0x9900].start.unwrap();
                assert_eq!(
                    boundary.duration_since(start),
                    std::time::Duration::from_secs(2)
                );
            });
        });
        assert!(MOVIES.with(|registry| registry.lock().unwrap().is_empty()));
        let error = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            crate::SuspendedSession::with_current_at(&mut saved, boundary, || {
                panic!("capture failed")
            });
        }));
        assert!(error.is_err());
        assert!(saved.is_some());
        assert!(MOVIES.with(|registry| registry.lock().unwrap().is_empty()));
        saved
            .as_mut()
            .unwrap()
            .resume_at(boundary + std::time::Duration::from_secs(30));
        MOVIES.with(|registry| {
            let start = registry.lock().unwrap()[&0x9900].start.unwrap();
            assert_eq!(
                (boundary + std::time::Duration::from_secs(30)).duration_since(start),
                std::time::Duration::from_secs(2)
            );
        });
        drop(saved);
        reset();
    }
}
