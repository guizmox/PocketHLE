#![allow(clippy::chunks_exact_to_as_chunks)]
//! Kernel-side scaffolding: virtual address space, thunk allocator,
//! thread state, scheduling.
//!
//! In PocketHLE every emulated process owns a single 32-bit address
//! space. The kernel is responsible for:
//!
//! * Mapping the loaded PE image into the CPU.
//! * Allocating a contiguous "thunk" region — one 4-byte slot per
//!   imported symbol — and patching the IAT so that calls into a
//!   foreign DLL transfer control to a known address that the CPU
//!   has marked with a code hook. When the hook fires, the host
//!   dispatches the call through [`Dispatcher`].
//! * Maintaining a stack and minimal heap for the emulated thread.
//!
//! The kernel does **not** implement individual API functions — that
//! is the responsibility of `pocket-winceapi`. Instead, the kernel
//! exposes a [`Dispatcher`] trait that an API layer registers itself
//! against.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use byteorder::{ByteOrder, LittleEndian};
use indexmap::IndexMap;
use thiserror::Error;

use pocket_cpu::{
    dump_mem_around, dump_regs, dump_stack_code_addrs, regs::ArmReg, Arch, Cpu, CpuError, Prot,
    StopReason,
};
use pocket_pe::{machine, ImportBinding, ImportSymbol, LoadedImage, ResourceEntry};

pub mod accelerometer;
pub mod async_keys;
pub mod audio;
pub mod automation;
pub mod bluetooth;
pub mod callback_frame;
pub mod camera;
pub mod caret;
pub mod ce_hive;
pub mod ce_runtime;
pub mod ce_services;
pub mod cedb;
pub mod classic_sip;
pub mod clipboard;
pub mod colors;
pub mod com;
pub mod com_error;
pub mod console;
pub mod controls;
pub mod crypto;
pub mod desktop_services;
pub mod device_identity;
pub mod device_settings;
pub mod device_status;
pub mod dll_lifecycle;
pub mod fibers;
pub mod file_mapping;
pub mod font;
pub mod framebuffer;
pub mod keyboard_hook;
pub mod property_sheets;
pub mod system_sound;
pub mod taskbar;
pub mod timed_send;
pub mod window_aux;
mod window_bars;
mod window_cleanup;
mod window_compositor;
pub mod windowing;

mod device_snapshot;
pub mod gapi;
pub mod gdi;
pub mod gdi_frame;
pub mod gps;
pub mod guest_clock;
mod hss_snapshot;
mod kernel_snapshot;
pub use device_snapshot::{DeviceRestoreDomain, DeviceSnapshot};
pub use hss_snapshot::HssSnapshot;
pub use kernel_snapshot::KernelSnapshot;
mod schedule_snapshot;
pub use schedule_snapshot::ScheduleSnapshot;
pub mod gz;
pub mod handles;
#[cfg(test)]
mod heap_virtual_tests;
pub mod image_memory;
pub mod image_metadata;
pub mod imaging;
pub mod internet;
pub mod ipv4;
mod key_repeat;
pub mod local_document;
pub mod local_stream;
pub mod memory_division;
mod mips_native_thunks;
pub mod msgbox;
pub mod msxml;
pub mod native_thunks;
pub mod power;
mod process_control;
pub mod processor_info;
pub mod registry;
pub mod sdl;
pub mod serial;
pub mod shared_objects;
pub mod shell_keyboard;
pub mod shell_menu;
pub mod sms;
pub mod stylus_stick;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
pub mod text;
mod text_input;
mod thread_errors;
mod tls;
pub mod touch_steering;
pub mod tracker;
pub mod vfs;
pub mod vibration;
pub mod zlib;

pub use audio::{AudioEngine, AudioTap, GuestFormat, VoiceParams};
pub use framebuffer::{Framebuffer, FB_BYTES, FB_HEIGHT, FB_WIDTH};
pub use gdi::{GdiState, Surface};

/// Compatibility identity for standalone applications without an override.
pub const DEFAULT_POCKET_PC_VERSION: (u32, u32, u32) = (5, 2, 19208);

/// Default base address of the synthetic IAT thunk pool.
pub const THUNK_REGION_BASE: u32 = 0x7000_0000;
/// Size, in bytes, of every IAT thunk slot. Most slots only hold a
/// single `bx lr` (the CPU hook stops us first and the dispatcher
/// handles the call), but a handful of pure-arithmetic CRT helpers
/// (`__rt_sdiv`, `__adds`, `__stoi`, …) are patched with native
/// ARM/VFP code so the JIT executes them with zero callback
/// overhead. The largest of those — the f64 helpers — needs ~6
/// instructions, so 32 bytes (8 instructions) is plenty and keeps
/// every thunk on a 32-byte cache line.
pub const THUNK_STRIDE: u32 = 32;
/// Base of the WinCE "slot 0" process view. Images based above this
/// address are additionally aliased here, because WinCE ARM CRT
/// startup code addresses itself through slot-relative pointers.
/// Images already based at [`SLOT_ALIAS_BASE`] need no alias — the
/// real section mapping *is* the slot view.
pub const SLOT_ALIAS_BASE: u32 = 0x0001_0000;
/// Size of the slot-0 alias window (128 KiB).
pub const SLOT_ALIAS_SIZE: u32 = 0x0002_0000;
/// Default stack size (256 KiB).
pub const DEFAULT_STACK_SIZE: u32 = 0x40000;
/// Default top of stack — chosen so that ARM-style descending stacks
/// stay below the thunk region.
pub const DEFAULT_STACK_TOP: u32 = 0x6000_0000;

/// Formats advertised to OpenGL ES 1.x clients by the EGL bridge.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EglSurfaceFormat {
    #[default]
    Auto,
    Rgb565Only,
    Rgba8888Only,
}

/// Base of the WinCE kernel callback / trap region. Real Pocket PC
/// kernels publish a sea of small syscall trampolines starting at
/// `0xF000_0000`; coredll routes things like exception delivery and
/// `KernelIoControl` through fixed offsets into this page. Under HLE
/// we don't run the kernel at all, but several library routines still
/// load function pointers out of this range and `bx` to them, so we
/// have to make the address space at least valid. We map a 64 KiB
/// page filled with `bx lr` so any such jump returns harmlessly.
pub const KERNEL_TRAP_BASE: u32 = 0xF000_0000;
pub const STATIC_DLL_ATTACH_RETURN_VA: u32 = KERNEL_TRAP_BASE + 12;
/// SDL 1.2 GAPI_Activate is a void callback with an empty body. Reserve a
/// dedicated ARM `bx lr` in the unhooked part of the return page.
pub const SDL_GAPI_ACTIVATE_VA: u32 = KERNEL_TRAP_BASE + 0x14;
pub const KERNEL_TRAP_SIZE: u32 = 0x0001_0000;
// CE implicit-call ABI: FIRST_METHOD - ((api_set << 8) | method) * 4.
const CE_FIRST_METHOD: u32 = 0xF001_0000;
const CE_LEGACY_SHELL_TRAP: u32 = CE_FIRST_METHOD
    - ((ce_services::LEGACY_SHEL_API_SET << 8) | ce_services::SHEL_CREATE_EXPLORER_INSTANCE as u32)
        * 4;
pub const LEGACY_SHELL_OPEN_HANDLER: &str = "__PocketHleLegacyShellOpen";
const CE_PROCESS_API_SET: u32 = 2;
const CE_PROCESS_TERMINATE_METHOD: u32 = 2;
pub const CE_TERMINATE_PROCESS_TRAP: u32 =
    CE_FIRST_METHOD - ((CE_PROCESS_API_SET << 8) | CE_PROCESS_TERMINATE_METHOD) * 4;
const CE6_FIRST_METHOD: u32 = 0xF102_0000;
const CE6_METHOD_BASE: u32 = 0xF100_0000;

pub const fn ce6_method_address(set: u8, method: u8) -> u32 {
    CE6_FIRST_METHOD - (((set as u32) << 8) | method as u32) * 4
}

fn decode_ce_method(addr: u32, base: u32, first_method: u32) -> Option<(u32, u32)> {
    if addr & 3 != 0 || !(base..first_method).contains(&addr) {
        return None;
    }
    let encoding = (first_method - addr) / 4;
    let set = encoding >> 8;
    (set < 128).then_some((set, encoding & 0xFF))
}
// Slots containing process, thread and synthetic callback trampolines retain
// their existing hooks. The legacy native service range is mapped already.
const CE4_NATIVE_TRAPS_START: u32 = KERNEL_TRAP_BASE + 0x404;
const CE4_NATIVE_TRAPS_END: u32 = CE_FIRST_METHOD - 0xBFF;
pub const CE_CURRENT_PROCESS_HANDLE: u32 = 64 + CE_PROCESS_API_SET;

/// Synthetic "process exit" trampoline. We install this address as
/// the initial value of `LR` before the guest enters its entry
/// point, so that when the entry point eventually returns (via a
/// regular `bx lr` / `pop {pc}` sequence) the CPU jumps to this
/// well-known address instead of an uninitialised LR=0. The run
/// loop has a code hook on this address that turns the hit into a
/// graceful `DispatchOutcome::Halt`-equivalent shutdown — without
/// this, every Pocket PC game crashes with `pc=0x00000000` once it
/// finishes running its `mainCRTStartup` even though it ran
/// hundreds of thousands of API calls successfully on the way out.
pub const PROCESS_EXIT_TRAMPOLINE_VA: u32 = 0xF000_FF00;
/// Host scheduler continuation; never executed as guest ARM code.
pub const THREAD_SCHEDULER_IDLE_VA: u32 = 0xF000_0004;
/// First synthetic return address for a guest thread created by CreateThread.
pub const THREAD_EXIT_TRAMPOLINE_BASE: u32 = 0xF000_FE00;

/// Base of the WinCE user-mode shared kernel data page. Real Pocket
/// PC kernels publish a per-process read-only view of the
/// `KDataStruct` at `USER_KPAGE = 0xFFFF_C800`. coredll itself, the
/// MS C runtime, and a lot of inline-assembly inside Pocket PC games
/// read this struct directly: `lpvTls` (offset 0x000) is a pointer
/// to the per-thread TLS slot array, and `ahSys[1..2]` (offsets
/// 0x008 / 0x00C) hold the current-thread / current-process
/// pseudo-handles. Without this page mapped, any game that touches
/// TLS or queries its own process handle through the user kdata
/// short-cut crashes with `READ_UNMAPPED` long before it reaches
/// `WinMain` (Bejeweled, Zuma, Bejeweled 2 — all do this).
///
/// We map a single 4 KiB page covering 0xFFFF_C000..0xFFFF_D000.
/// That's enough room for the entire `KDataStruct` (the largest
/// documented field — `aInfo[]` — ends well before 0x300) plus a
/// 256-byte TLS array which we host inside the same page and point
/// `lpvTls` at.
pub const USER_KDATA_PAGE_BASE: u32 = 0xFFFF_C000;
pub const USER_KDATA_PAGE_SIZE: u32 = 0x0000_1000;
/// Address of the `KDataStruct` itself.
pub const USER_KDATA_STRUCT_VA: u32 = 0xFFFF_C800;
/// Address of the in-page TLS slot array (`lpvTls` value). We pick
/// 0xFFFFCB00 — well past the `KDataStruct` so we don't collide
/// with documented fields.
pub const USER_KDATA_TLS_ARRAY_VA: u32 = 0xFFFF_CB00;
/// Number of TLS slots we expose. The real WinCE limit is 64
/// (`TLS_MINIMUM_AVAILABLE`), and slots are 4 bytes each, so the
/// array fits in 256 bytes.
pub const TLS_SLOT_COUNT: u32 = 64;
/// Pseudo-handle returned by `GetCurrentThread`.
pub const FAKE_CURRENT_THREAD_HANDLE: u32 = 0xC0DE_0001;
/// Pseudo-handle returned by `GetCurrentProcess`.
pub const FAKE_CURRENT_PROCESS_HANDLE: u32 = 0xC0DE_0002;

/// `HINSTANCE` of the game module. Handed to the guest entry point in
/// r0 (Windows CE passes the `WinMain` arguments straight to the EXE
/// entry point) and returned by `GetModuleHandleW(NULL)`, so the two
/// always agree: games routinely compare `hInstance` against
/// `GetModuleHandle(NULL)` before registering their window class.
pub const PROCESS_INSTANCE_HANDLE: u32 = 0x1000_0000;

/// Fallback value for [`KernelState::module_path`] when the frontend
/// has no better information (a bare `.exe` handed to the CLI).
pub const DEFAULT_MODULE_PATH: &str = "\\Program Files\\Game\\Game.exe";
/// `SW_SHOWNORMAL`, the `nCmdShow` value the CE shell passes when it
/// launches an application from the Programs list.
pub const SW_SHOWNORMAL: u32 = 1;

/// Base of the guest-side heap region. 16 MiB is plenty for the
/// little games we target and still leaves headroom for the stack.
pub const HEAP_BASE: u32 = 0x5000_0000;
/// 64 MiB. Real Pocket PC processes only get ~32 MiB of total VA,
/// but games almost never come close to that — and our handle table
/// for `CreateDIBSection` etc. lives inside the same heap region,
/// so we keep it generous so back-to-back DIB allocations don't run
/// the game into an unmapped page.
pub const HEAP_SIZE: u32 = 0x0400_0000;

/// Guest-visible RAM window used by GAPI for direct framebuffer writes.
pub const SYNTHETIC_FRAMEBUFFER_BASE: u32 = 0x7800_0000;

/// Base of the region runtime-loaded modules are mapped at.
///
/// A fair number of Pocket PC titles split their artwork into a
/// resource-only satellite DLL and pull it in with `LoadLibraryW`
/// (Solitaire's `pegcards.dll` carries nothing but the card faces —
/// zero exports, 132 KiB of `.rsrc`). Those images have to live
/// somewhere the main image, heap, stack and thunk pool don't, so we
/// hand each one a 16 MiB slot in the otherwise unused window between
/// the EXE (low addresses) and the heap at [`HEAP_BASE`].
pub const MODULE_REGION_BASE: u32 = 0x3000_0000;
/// Distance between consecutive runtime module bases. WinCE satellite
/// DLLs are tiny; 16 MiB each is absurdly generous and keeps the
/// arithmetic trivial.
pub const MODULE_REGION_STRIDE: u32 = 0x0100_0000;
/// One past the last address [`MODULE_REGION_BASE`] may grow into, so
/// the 16th `LoadLibraryW` fails instead of colliding with the heap.
pub const MODULE_REGION_END: u32 = 0x5000_0000;

/// "bx lr" in ARM mode (little endian).
pub const ARM_BX_LR: [u8; 4] = [0x1e, 0xff, 0x2f, 0xe1];
/// Windows CE's ARM debugger breakpoint instruction.
pub const WINCE_BREAKPOINT: u32 = 0xe600_0010;

/// `jr ra; nop` in MIPS32 little-endian mode.
pub const MIPS_JR_RA: [u8; 8] = [0x08, 0x00, 0xe0, 0x03, 0x00, 0x00, 0x00, 0x00];

fn return_stub_bytes(arch: Arch) -> [u8; 8] {
    match arch {
        Arch::Arm => [
            ARM_BX_LR[0],
            ARM_BX_LR[1],
            ARM_BX_LR[2],
            ARM_BX_LR[3],
            ARM_BX_LR[0],
            ARM_BX_LR[1],
            ARM_BX_LR[2],
            ARM_BX_LR[3],
        ],
        Arch::Mips => MIPS_JR_RA,
    }
}

/// How often the run loop is allowed to poll the guest framebuffer and
/// call the frame hook when the guest has not announced a new frame
/// itself.
///
/// A slice ends on *every* emulated WinCE API call, and Zuma makes
/// ~8 500 of them per displayed frame. `sync_guest_framebuffer` has to
/// read the whole guest framebuffer back through the CPU backend and
/// compare it against the host copy in order to notice that a software
/// renderer wrote pixels with plain stores — 6 µs at 240x320 and 38 µs
/// at 800x480 (`mem_read_framebuffer_cost` in pocket-cpu measures
/// both). Doing that once per API call burned 7.5 s of Zuma's 22.7 s
/// run at 240x320, and 8 500 × 38 µs is 327 ms per frame at 800x480 —
/// a hard ~3 fps ceiling, which is exactly how the 800x480 mode
/// behaved. The pixels change at most ~60 times a second, so polling
/// on a wall clock finds every frame a display can show while costing
/// ~1 % of one core.
///
/// Frames the guest announces itself (`eglSwapBuffers`, `GXEndDraw`, a
/// `memcpy` into the raw framebuffer) still reach the hook on the very
/// slice they happen, because the run loop also presents whenever
/// `frame_counter` has moved — the cadence only bounds the *polling*.
const PRESENT_POLL_INTERVAL: Duration = Duration::from_millis(4);

/// Input and stop requests must progress even when the image is unchanged.
const FRONTEND_POLL_INTERVAL: Duration = Duration::from_millis(4);

/// Polling cadence once the guest has proven it announces its own
/// frames, and how long that proof stays good.
///
/// Zuma presents by `memcpy`ing its backbuffer over the raw
/// framebuffer in one call, which `sync_direct_framebuffer_write`
/// catches on the slice it happens. For a game that does that, the
/// [`PRESENT_POLL_INTERVAL`] read-back is pure loss: it found zero
/// changes across a 60-frame capture while costing 104 µs per poll at
/// 800x480 — 250 polls a second, 2.6 % of a core spent proving that
/// the pixels are the ones we already have.
///
/// So back the poll off to a slow safety net while the announcements
/// keep arriving. The poll cannot be dropped outright: a game is free
/// to blit part of its frame with `memcpy` and the rest with plain
/// stores, and only the read-back sees the latter. Trust is therefore
/// leased, not granted — [`DIRECT_PRESENT_TRUST`] after the last
/// announced frame the fast cadence comes back, so a game that
/// switches blit routines mid-run recovers on its own.
const PRESENT_POLL_BACKOFF: Duration = Duration::from_millis(250);

/// How long an announced frame keeps the poll on its slow cadence.
/// Comfortably longer than one frame at any playable rate, short
/// enough that recovering from a mid-run switch of blit routine costs
/// a stutter rather than a hang.
const DIRECT_PRESENT_TRUST: Duration = Duration::from_millis(500);

/// Install stop-on-execute hooks over `slots`, merging every run of
/// adjacent [`THUNK_STRIDE`]-spaced slots into one ranged hook.
///
/// Unicorn walks its whole code-hook list on each `emu_start`, and
/// PocketHLE re-enters the guest once per emulated WinCE API call, so
/// that walk is on the hottest path there is. A software-rendered game
/// such as Zuma makes ~8 500 API calls per displayed frame; with one
/// hook per thunk slot — ~200 imports plus ~4 970 `GetProcAddress`-able
/// dynamic exports across the seven emulated DLLs — the walk measured
/// 27 µs per call (~3.7 ns/hook), i.e. 230 ms of pure hook-list
/// bookkeeping per frame. One hook per contiguous run brings that back
/// to ~120 ns (`jit_slice_round_trip_cost` in pocket-cpu measures both).
///
/// `slots` must contain *only* slots whose stub is the `bx lr` return
/// stub: a native-ARM or constant-return thunk swallowed by a range
/// would trap into the dispatcher instead of executing the code that
/// was patched into it. The loader guarantees this by pushing a slot
/// only on the branch that writes the return stub.
fn install_coalesced_code_hooks(cpu: &mut dyn Cpu, slots: &[u32]) -> Result<(), KernelError> {
    let mut iter = slots.iter().copied();
    let Some(mut lo) = iter.next() else {
        return Ok(());
    };
    let mut hi = lo;
    for va in iter {
        if va == hi + THUNK_STRIDE {
            hi = va;
            continue;
        }
        cpu.add_code_hook_range(lo, hi + THUNK_STRIDE - 1)?;
        lo = va;
        hi = va;
    }
    cpu.add_code_hook_range(lo, hi + THUNK_STRIDE - 1)?;
    Ok(())
}

#[derive(Debug, Error)]
pub enum KernelError {
    /// A guest runtime exception, raised by the API dispatcher before another
    /// emulated instruction executes. Context is owned text, never host state.
    #[error("{runtime} exception {cause} (OS {os_error})")]
    RuntimeException {
        runtime: &'static str,
        cause: u32,
        os_error: u32,
        path: Vec<u16>,
    },
    #[error("cpu error: {0}")]
    Cpu(#[from] CpuError),
    #[error("loader error: {0}")]
    Loader(String),
    #[error("dispatcher error: {0}")]
    Dispatch(String),
    /// A shared host owner cannot be trusted after synchronization failed.
    /// Preserve this error through HLE dispatch instead of returning guest success.
    #[error("shared state unavailable: {0}")]
    SharedState(&'static str),
}

/// External input the host frontend wants delivered to the guest.
///
/// Real Pocket PC apps see input as window messages — `WM_LBUTTONDOWN` /
/// `WM_LBUTTONUP` / `WM_KEYDOWN` / `WM_KEYUP` arriving via the
/// `GetMessageW` queue. The host frontends (egui desktop, JNI Android,
/// optionally CLI) push these events into [`KernelState::pending_input`]
/// and the synthetic message pump in `pocket-winceapi::coredll` drains
/// the queue and converts each event into the right MSG before falling
/// back to its synthetic timer / paint loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum InputEvent {
    /// Left stick for touch steering or simulated tilt, display-relative, -1000..1000.
    TouchSteeringPosition {
        x: i16,
        y: i16,
    },
    /// Host-only Pocket PC stylus velocity, in guest pixels/second. Never a VK.
    StylusAim {
        x: i16,
        y: i16,
    },
    /// Host presentation rotation; consumed by the SIP, never sent to the guest.
    KeyboardRotation {
        turns: u8,
    },
    /// Committed host text, independent of physical game key bindings.
    Text {
        character: char,
    },
    /// Stylus down at game-space `(x, y)` (0..240, 0..320). Translated
    /// into `WM_LBUTTONDOWN` with the standard `lParam = (y << 16) | x`.
    PointerDown {
        x: u16,
        y: u16,
    },
    /// Stylus up. Translated into `WM_LBUTTONUP`.
    PointerUp {
        x: u16,
        y: u16,
    },
    /// Stylus movement while held down. Translated into `WM_MOUSEMOVE`.
    PointerMove {
        x: u16,
        y: u16,
    },
    /// Injected CE right/middle/wheel input shares the ordered input queue.
    MouseMessage {
        message: u32,
        x: u16,
        y: u16,
        data: i16,
    },
    /// Hardware / D-pad / virtual-keyboard key press. `vk` is a
    /// standard Win32 virtual-key code (e.g. `VK_LEFT = 0x25`).
    KeyDown {
        vk: u16,
    },
    KeyUp {
        vk: u16,
    },
    /// A CE desktop hotkey is routed before focus-dependent key delivery.
    HotKey {
        registration: window_aux::HotKey,
        down: bool,
        notify: bool,
    },
}

impl InputEvent {
    pub fn key_edge(self) -> Option<(u16, bool)> {
        match self {
            Self::KeyDown { vk } => Some((vk, true)),
            Self::KeyUp { vk } => Some((vk, false)),
            Self::HotKey {
                registration, down, ..
            } => Some((registration.key, down)),
            _ => None,
        }
    }
}

/// How a guest asked to be told that a `waveOut` buffer finished
/// playing. Taken from the `fdwOpen` flags handed to `waveOutOpen`.
///
/// Getting this right is what keeps streamed music going: a game
/// submits two or three buffers up front and only queues the next one
/// once it is told an old one drained. Ignoring the notification meant
/// audio stopped after the first couple of buffers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum WaveCallbackKind {
    /// `CALLBACK_NULL` -- the guest polls `WHDR_DONE` instead.
    #[default]
    None,
    /// `CALLBACK_WINDOW` -- post `MM_WOM_DONE` to a window.
    Window,
    /// `CALLBACK_TASK` / `CALLBACK_THREAD` -- post `MM_WOM_DONE` as a
    /// thread message (`hwnd == 0`).
    Thread,
    /// `CALLBACK_FUNCTION` -- call the guest's `waveOutProc`.
    Function,
    /// `CALLBACK_EVENT` -- signal an event handle.
    Event,
}

/// A `WAVEHDR` the guest handed to `waveOutWrite` that we have not
/// reported as finished yet.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct PendingWaveBuffer {
    /// Fake HWAVEOUT this buffer belongs to.
    pub handle: u32,
    /// Guest address of the `WAVEHDR`.
    pub hdr: u32,
    /// Playback cursor, in guest samples since the last
    /// `waveOutOpen` / `waveOutReset`, at which this buffer is done.
    pub end_cursor: u64,
}

/// Guest memory behind a repeated live wave backing: an explicit single-header
/// loop or consecutive ordinary WAVEHDR aliases. Interstellar Flames 2 and
/// LeoFS edit their mixer rings after waveOutWrite returns.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct LiveWaveLoop {
    pub hdr: u32,
    pub data: u32,
    pub bytes: u32,
}

/// One multimedia timer and its dedicated cooperative callback thread.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct MultimediaTimer {
    pub worker: usize,
    pub worker_sp: u32,
    pub cpsr: u32,
    pub thunk: u32,
    pub callback: u32,
    pub user: u32,
    pub delay: u32,
    pub flags: u32,
    pub deadline: u64,
    pub cancelled: bool,
    pub in_callback: bool,
}

#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct WaveOutDevice {
    pub callback_kind: WaveCallbackKind,
    pub callback_target: u32,
    pub instance: u32,
    pub owner_thread: usize,
    pub format: GuestFormat,
    pub paused: bool,
}

/// State shared by all open `waveOut` handles.
#[derive(Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct WaveOutState {
    /// WinMM mixer opens have their own lifetime; never alias wave/file handles.
    pub mixer_handles: std::collections::HashSet<u32>,
    pub next_mixer_handle: u32,
    /// Optional compatibility budget for simultaneously open output handles.
    /// None preserves the unbounded software mixer. This is not a measured
    /// hardware voice count; device launchers may explicitly opt into a budget.
    pub open_handle_limit: Option<usize>,
    /// Legacy/current handle used while dispatching a callback.
    pub handle: u32,
    /// Independently opened WinMM output handles.
    pub devices: HashMap<u32, WaveOutDevice>,
    pub live_loops: HashMap<u32, LiveWaveLoop>,
    /// Last PCM bytes decoded for each live, guest-writable wave ring.
    pub loop_pcm_bytes: HashMap<u32, Vec<u8>>,
    /// Reused readback storage; unchanged rings require no PCM allocation.
    pub loop_pcm_readback: Vec<u8>,
    /// Monotonic allocator for synthetic HWAVEOUT values.
    pub next_handle: u32,
    pub callback_kind: WaveCallbackKind,
    /// Window handle, thread id, `waveOutProc` pointer or event
    /// handle, depending on `callback_kind`.
    pub callback_target: u32,
    /// `dwInstance` from `waveOutOpen`, passed back unchanged.
    pub instance: u32,
    /// Cumulative guest samples accepted by `waveOutWrite`.
    pub written_samples: u64,
    /// Which guest thread opened the device (0 = main, n = `threads[n-1]`).
    /// `CALLBACK_TASK` notifications belong to that thread's queue, so
    /// the main loop must not swallow them.
    pub owner_thread: usize,
    /// Buffers still playing, in submission order.
    pub pending: VecDeque<PendingWaveBuffer>,
    /// `waveOutPause` stops retiring buffers until `waveOutRestart`.
    pub paused: bool,
    /// `CALLBACK_FUNCTION` buffers waiting for their `waveOutProc`
    /// call. The message pump drains this by re-entering the guest.
    pub function_done: VecDeque<(u32, u32, u32, u32)>,
    /// Driver completions awaiting delivery to an already-signalled auto-reset
    /// callback event. A large host block must not collapse several returns.
    pub event_done: VecDeque<u32>,
    /// Set while the guest is executing `waveOutProc`, so the pump
    /// knows to restore the interrupted call's registers when the
    /// callback returns.
    pub function_frame: Option<(usize, u32, GuestCallFrame)>,
}

/// One `hssSound` or `hssMusic` object the guest constructed.
///
/// HSS is a C++ library: the game news up an object, calls `load` with
/// a filename, and then hands the object's `this` pointer to
/// `hssSpeaker::playSound` / `playMusic`. We keep the decoded PCM here,
/// keyed by that same `this` pointer, because the guest-side object is
/// opaque to us — it is whatever the real `hss.dll` would have put
/// there, and we never run the real one.
#[derive(Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct HssClip {
    /// Decoded interleaved PCM, ready for [`AudioEngine::play_voice_with`].
    ///
    /// Shared rather than owned: a game re-loads the same track into a
    /// fresh object on every level change, and a rendered module runs
    /// to tens of megabytes. The `Arc` lets those loads — and each
    /// `play`, which needs the samples while `kernel` is borrowed —
    /// alias one decode instead of copying it.
    pub samples: Arc<Vec<i16>>,
    pub format: GuestFormat,
    /// Set by `hssSound::loop` / `hssMusic::loop`.
    pub looped: bool,
    /// Per-object volume, 0..=64 in HSS's own scale.
    pub volume: u32,
    /// Guest path the clip came from, for logging.
    pub path: String,
}

/// One stable HSS playback channel, owned by its speaker and channel index.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct HssChannel {
    pub pointer: u32,
    pub group: u32,
    pub volume: u32,
    pub pan: u32,
    pub master: f32,
    pub format: GuestFormat,
    pub rate: u32,
    pub frames: u64,
    #[serde(skip, default = "std::time::Instant::now")]
    pub started: std::time::Instant,
    pub offset: u64,
    pub stopped: bool,
    pub paused: bool,
    pub suspended: bool,
    pub looped: bool,
    pub music: bool,
}
impl HssChannel {
    pub fn new(group: u32) -> Self {
        Self {
            pointer: 0,
            group,
            volume: 64,
            pan: 128,
            master: 1.0,
            format: GuestFormat::default(),
            rate: 22050,
            frames: 0,
            started: std::time::Instant::now(),
            offset: 0,
            stopped: true,
            paused: false,
            suspended: false,
            looped: false,
            music: false,
        }
    }
    pub fn position(&self) -> u64 {
        let position =
            self.offset
                .saturating_add(if self.paused || self.suspended || self.stopped {
                    0
                } else {
                    (self.started.elapsed().as_secs_f64() * self.rate as f64) as u64
                });
        if self.looped && self.frames != 0 {
            position % self.frames
        } else {
            position.min(self.frames)
        }
    }
    pub fn active(&self) -> bool {
        !self.stopped
            && self.frames > 0
            && (self.looped || self.paused || self.suspended || self.position() < self.frames)
    }
}

/// Everything we track for `hss.dll`.
#[derive(Debug)]
pub struct HssState {
    pub channels: HashMap<(u32, u32), HssChannel>,
    pub speakers: HashMap<u32, (u32, u32)>,
    pub suspended_speakers: std::collections::HashSet<u32>,
    /// Loaded clips, keyed by the `this` pointer of the `hssSound` /
    /// `hssMusic` object that owns them.
    pub clips: HashMap<u32, HssClip>,
    /// Decoded PCM keyed by guest path, so loading a file a second time
    /// reuses the first decode. Rendering a Protracker module is the
    /// expensive half of `load` — JumpyBall re-loads `mainmenu.tkm`
    /// three times before the first level even starts — and the result
    /// is a pure function of the file, so it is safe to keep.
    pub decoded: HashMap<String, (GuestFormat, Arc<Vec<i16>>)>,
    /// Mixer output rate from `hssSpeaker::open`. HSS resamples every
    /// clip to this, and so do we — the guest picked it, so it is what
    /// the game expects to hear.
    pub format: GuestFormat,
    /// Master volumes from `volumeSounds` / `volumeMusics`, 0..=64.
    /// The getters the guest also imports have to return what it set.
    pub sound_volume: u32,
    pub music_volume: u32,
    /// `true` once `hssSpeaker::open` has run.
    pub opened: bool,
}

impl Default for HssState {
    fn default() -> Self {
        Self {
            channels: HashMap::new(),
            speakers: HashMap::new(),
            suspended_speakers: std::collections::HashSet::new(),
            clips: HashMap::new(),
            decoded: HashMap::new(),
            format: GuestFormat::default(),
            // HSS's own default, and what JumpyBall sets anyway.
            sound_volume: 64,
            music_volume: 64,
            opened: false,
        }
    }
}

/// Voice group for `hssSpeaker::playSound`, so `stopSounds` can silence
/// effects without touching the music.
pub const HSS_SOUND_GROUP: u32 = 1;
/// Voice group for `hssSpeaker::playMusic`.
pub const HSS_MUSIC_GROUP: u32 = 2;

/// A modal dialog put up by `DialogBoxIndirectParamW` / `DialogBoxParamW`.
///
/// These APIs block: they run their own message pump and do not return
/// until the dialog's procedure calls `EndDialog`, whose `nResult`
/// becomes the return value. The HLE keeps the guest parked inside the
/// API thunk for the duration — the same technique `MessageBoxW` uses —
/// so this records what the parked call is waiting for.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ModalDialog {
    /// Modal call suspended while a nested DialogBox runs on the same thread.
    pub parent: Option<Box<ModalDialog>>,
    pub thread: usize,
    /// Input routing to restore when the blocking modal returns.
    pub previous_active: u32,
    pub previous_focus: u32,
    /// The blocking API caller, before WM_INITDIALOG/WM_COMMAND detours.
    pub frame: GuestCallFrame,
    /// Synthetic `HWND` the dialog's panel and controls are registered
    /// under, so its children are addressed separately from a
    /// `CreateDialog*` panel that may already be on screen.
    pub hwnd: u32,
    /// The guest's `DialogProc`.
    pub proc: u32,
    /// `EndDialog`'s `nResult` once it has been called. `None` means the
    /// dialog is still up.
    pub result: Option<u32>,
    /// Set once `WM_INITDIALOG` has been delivered, so the parked call
    /// does not send it again on every re-dispatch.
    pub initialised: bool,
    /// Control id of the `WM_COMMAND` most recently handed to the
    /// `DialogProc`, cleared as soon as it has been examined.
    ///
    /// This is how `DefDlgProc`'s behaviour is reproduced: an `IDOK` or
    /// `IDCANCEL` the application does not act on itself ends the dialog
    /// anyway, and the only way to know it did not act is to look once
    /// its handler has returned.
    pub dispatched: Option<u32>,
    /// Former idle-cancellation counter, retained in the snapshot layout.
    pub spins: u32,
}

/// A commctrl status bar created via `CreateStatusWindow{A,W}`.
///
/// Pocket PC titles use this for the strip along the bottom edge of
/// the client area — PPC2002 Solitaire puts `Time: n` and `Score: n`
/// there. The control owns its own pixels on a real device: the app
/// only ever sends it `SB_SETPARTS` / `SB_SETTEXT`, and never paints
/// the text itself (Solitaire imports no text-output API at all). So
/// the HLE has to both remember the parts and draw them.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct StatusBar {
    /// Parent window the bar is docked to the bottom of.
    pub parent: u32,
    /// Height in pixels, from the `CreateStatusWindow` call.
    pub height: i32,
    /// Right edge of each part, in client coordinates, as handed to us
    /// by `SB_SETPARTS`. A trailing `-1` means "out to the right edge"
    /// and is stored as the client width at draw time.
    pub part_edges: Vec<i32>,
    /// Current text of each part, indexed by part number. Sparse:
    /// `SB_SETTEXT` may set part 3 before part 0 exists.
    pub part_text: Vec<String>,
    /// Cleared whenever the text or parts change so the next frame
    /// repaints the strip.
    pub dirty: bool,
}

impl StatusBar {
    /// Height a real Pocket PC status bar occupies. The control sizes
    /// itself from the UI font on a device; we can't, so this is
    /// measured off the PPC2002 reference screenshot, where the strip
    /// spans rows 275..294 of a 320-row screen — 19 px. Our built-in
    /// font is 8 px tall, which [`Self::render`] centres in that space.
    ///
    /// Note the reference has 45 px of chrome below the board, but the
    /// remaining 26 px are the shell's "New Tools" command bar, a
    /// separate window PocketHLE doesn't draw at all.
    pub const DEFAULT_HEIGHT: i32 = 19;

    /// Face colour — the classic `COLOR_BTNFACE` light grey.
    const BG: u16 = 0xC618;
    /// Text colour (`COLOR_BTNTEXT`).
    const FG: u16 = 0x0000;
    /// One-pixel highlight along the top edge, which is what makes the
    /// strip read as a raised control rather than a painted rectangle.
    const EDGE: u16 = 0xFFFF;

    /// Store `text` for `part`, growing the sparse vector as needed.
    pub fn set_part_text(&mut self, part: usize, text: String) {
        if part >= self.part_text.len() {
            self.part_text.resize(part + 1, String::new());
        }
        if self.part_text[part] != text {
            self.part_text[part] = text;
            self.dirty = true;
        }
    }

    /// Replace the part layout. Edges are right-hand x coordinates in
    /// client space; a negative edge means "extend to the right margin".
    pub fn set_parts(&mut self, edges: Vec<i32>) {
        if self.part_edges != edges {
            self.part_edges = edges;
            self.dirty = true;
        }
    }

    /// Effective height in pixels.
    pub fn height(&self) -> i32 {
        if self.height > 0 {
            self.height
        } else {
            Self::DEFAULT_HEIGHT
        }
    }

    /// `[left, right)` x range of part `i` for a `client_w`-wide bar.
    fn part_span(&self, i: usize, client_w: i32) -> (i32, i32) {
        let left = if i == 0 {
            0
        } else {
            self.part_edges.get(i - 1).copied().unwrap_or(0)
        };
        // SB_SETPARTS uses -1 for the final part to mean "run out to
        // the right edge"; anything unset behaves the same way.
        let right = match self.part_edges.get(i).copied() {
            Some(edge) if edge >= 0 => edge,
            _ => client_w,
        };
        (left.clamp(0, client_w), right.clamp(0, client_w))
    }

    /// Paint the bar along the bottom edge of `surf`.
    ///
    /// Called after the guest finishes its own `WM_PAINT`: on a device
    /// the bar is a sibling window that paints itself *after* the parent
    /// has filled the client area, and Solitaire does blit over the full
    /// client rect, so painting earlier would just be overdrawn.
    pub fn render(&self, surf: &mut Surface<'_>) {
        let (w, h) = surf.dimensions();
        self.render_at(surf, 0, 0, w as i32, h as i32, None);
    }
    pub(crate) fn render_at(
        &self,
        surf: &mut gdi::Surface<'_>,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        background: Option<u16>,
    ) {
        let (client_w, client_h) = (width, height);
        let bar_h = self.height().min(client_h);
        if bar_h <= 0 || client_w <= 0 {
            return;
        }
        let top = y.saturating_add(client_h - bar_h);
        surf.fill_rect(x, top, client_w, bar_h, background.unwrap_or(Self::BG));
        surf.fill_rect(x, top, client_w, 1, Self::EDGE);

        let text_y = top + 1 + ((bar_h - 1 - font::GLYPH_H) / 2).max(0);
        for (i, text) in self.part_text.iter().enumerate() {
            if text.is_empty() {
                continue;
            }
            let (left, right) = self.part_span(i, client_w);
            // Truncate rather than spill into the neighbouring part.
            let room = (right - left - 4).max(0);
            let max_chars = (room / font::GLYPH_W) as usize;
            if max_chars == 0 {
                continue;
            }
            let shown: String = text.chars().take(max_chars).collect();
            font::draw_str(
                surf,
                x.saturating_add(left).saturating_add(2),
                text_y,
                &shown,
                Self::FG,
            );
        }
    }
}

/// Registers of the API call we interrupted to run a guest callback
/// (`waveOutProc`, a `WndProc` receiving `WM_CREATE`, ...), so the
/// interrupted call can be resumed transparently afterwards.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct GuestCallFrame {
    /// R0..R3 of the interrupted call.
    pub args: [u32; 4],
    /// LR of the interrupted call — where it should return to.
    pub lr: u32,
    /// SP at the point we hijacked the call. Also used to tell a
    /// genuine callback return (SP back where it was) from a *nested*
    /// call to the same API from inside the callback (SP lower).
    pub sp: u32,
}

/// Registers saved by the DispatchMessage guest callback boundary.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct DispatchMessageFrame {
    /// Message being dispatched, retained across cooperative waits and snapshots.
    pub message: u32,
    pub args: [u32; 4],
    pub lr: u32,
    pub sp: u32,
    nonvolatile: [u32; 8],
}

impl DispatchMessageFrame {
    const NONVOLATILE: [ArmReg; 8] = [
        ArmReg::R4,
        ArmReg::R5,
        ArmReg::R6,
        ArmReg::R7,
        ArmReg::R8,
        ArmReg::R9,
        ArmReg::R10,
        ArmReg::R11,
    ];

    pub fn capture(cpu: &mut dyn Cpu, message: u32) -> Result<Self, KernelError> {
        let mut nonvolatile = [0; 8];
        for (value, reg) in nonvolatile.iter_mut().zip(Self::NONVOLATILE) {
            *value = cpu.read_reg(reg)?;
        }
        Ok(Self {
            message,
            args: [
                cpu.read_reg(ArmReg::R0)?,
                cpu.read_reg(ArmReg::R1)?,
                cpu.read_reg(ArmReg::R2)?,
                cpu.read_reg(ArmReg::R3)?,
            ],
            lr: cpu.read_reg(ArmReg::Lr)?,
            sp: cpu.read_reg(ArmReg::Sp)?,
            nonvolatile,
        })
    }

    pub fn restore(self, cpu: &mut dyn Cpu) -> Result<(), KernelError> {
        for (reg, value) in [ArmReg::R0, ArmReg::R1, ArmReg::R2, ArmReg::R3]
            .into_iter()
            .zip(self.args)
            .chain(Self::NONVOLATILE.into_iter().zip(self.nonvolatile))
        {
            cpu.write_reg(reg, value)?;
        }
        cpu.write_reg(ArmReg::Sp, self.sp)?;
        cpu.write_reg(ArmReg::Lr, self.lr)?;
        Ok(())
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct NotifyMessageFrame {
    pub thread: usize,
    pub thunk: u32,
    pub frame: GuestCallFrame,
    pub recipients: Vec<u32>,
}

/// A synchronous window callback belongs to the guest thread that entered it.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct WindowCallbackFrame {
    pub frame: GuestCallFrame,
    pub thread: usize,
}

impl std::ops::Deref for WindowCallbackFrame {
    type Target = GuestCallFrame;
    fn deref(&self) -> &Self::Target {
        &self.frame
    }
}

/// Per-thread continuation for IsDialogMessage's synchronous guest callbacks.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct DialogKeyFrame {
    pub thread: usize,
    pub thunk: u32,
    pub frame: GuestCallFrame,
    pub dialog: u32,
    pub target: u32,
    pub key: u32,
    pub stage: u8,
}

/// DestroyWindow holds HWND/procedure metadata until native MFC teardown returns.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct WindowDestroyFrame {
    pub thread: usize,
    pub thunk: u32,
    pub frame: GuestCallFrame,
    pub notifications: std::collections::VecDeque<(u32, u32)>,
    pub windows: Vec<u32>,
}

/// Single-line EDIT notifications run synchronously while caller guards are set.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct ControlNotifyFrame {
    pub thread: usize,
    pub thunk: u32,
    pub frame: GuestCallFrame,
    pub parent: u32,
    pub hwnd: u32,
    pub id: u32,
    pub result: u32,
    pub stage: u8,
}

/// Which leg of the synchronous `CreateWindowExW` message sequence is
/// currently running inside the guest `WndProc`.
///
/// Real Windows delivers `WM_CREATE` and then `WM_SIZE` before
/// `CreateWindowExW` returns. Solitaire computes its whole board layout
/// in the `WM_SIZE` arm, so a title that draws immediately after
/// `CreateWindowExW` — before it ever reaches its message pump — sees a
/// zeroed layout and refuses to paint.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MenuItem {
    pub id: u32,
    pub kind: u32,
    pub text: Vec<u16>,
    pub submenu: u32,
    pub data: u32,
    pub checked: u32,
    pub unchecked: u32,
    pub bitmap: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum CreateStage {
    /// No detour in flight.
    #[default]
    Idle,
    /// The `WndProc` is running `WM_CREATE`; `WM_SIZE` comes next.
    Create,
    /// The `WndProc` is running `WM_SIZE`, the last message of the
    /// sequence. When it returns, `CreateWindowExW` finally does too.
    Size,
    /// Initial show/activation/focus of a visible Pocket PC primary window,
    /// sent synchronously before CreateWindowExW returns.
    InitialCreate,
    /// Pocket PC initial ShowWindow focus notification, sent before return.
    InitialFocus,
}

/// A Win32 event object created by `CreateEventW`.
///
/// Real state matters: a Pocket PC worker thread typically loops on
/// `WaitForSingleObject(hQuit, small_timeout)` and only exits once the
/// event is actually signalled. Answering every wait with
/// `WAIT_OBJECT_0` made such threads quit on their first iteration —
/// which is why Asphalt 2 3D opened its wave device and then never
/// wrote a single buffer.
#[derive(Debug, Clone, Copy, Default, serde::Serialize, serde::Deserialize)]
pub struct EventObject {
    /// `bManualReset` — an auto-reset event clears itself when a wait
    /// on it succeeds.
    pub manual_reset: bool,
    pub signalled: bool,
}

/// Result of dispatching a hooked call back to the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchOutcome {
    /// Returned a value via R0; emulator should resume from LR.
    ReturnedR0(u32),
    /// Returned a 64-bit value via R0:R1.
    ReturnedR0R1(u32, u32),
    /// The host wants the emulator to stop entirely (graceful exit).
    Halt,
    /// The host has not implemented this API. PocketHLE will log a
    /// loud warning and synthesize a `0` return.
    Unimplemented,
    /// Reroute control flow into the guest at `pc`, leaving LR/SP and
    /// argument registers exactly as the handler set them up. Used to
    /// trampoline into guest WndProc / atexit / signal handlers from
    /// inside an HLE call (e.g. `DispatchMessageW`).
    JumpTo(u32),
}

/// Trait an API layer registers with the kernel. Called every time
/// emulated code reaches a thunk address.
pub trait Dispatcher {
    /// Give time-sensitive workers a turn when guest code exhausts a CPU slice
    /// without entering an API. Implementations must preserve the exact main
    /// continuation, including its registers and ARM/Thumb state.
    fn schedule_cpu_slice(
        &mut self,
        _cpu: &mut dyn Cpu,
        _kernel: &mut KernelState,
    ) -> Result<Option<u32>, KernelError> {
        Ok(None)
    }

    fn schedule_idle(
        &mut self,
        _cpu: &mut dyn Cpu,
        _kernel: &mut KernelState,
    ) -> Result<DispatchOutcome, KernelError> {
        Ok(DispatchOutcome::JumpTo(THREAD_SCHEDULER_IDLE_VA))
    }

    /// Complete backend rendering after the guest's framebuffer and window
    /// painting have settled, before the frontend can sample that image.
    fn finish_presentation(
        &mut self,
        _cpu: &mut dyn Cpu,
        _kernel: &mut KernelState,
    ) -> Result<(), KernelError> {
        Ok(())
    }

    fn dispatch(
        &mut self,
        cpu: &mut dyn Cpu,
        thunk: &Thunk,
        kernel: &mut KernelState,
    ) -> Result<DispatchOutcome, KernelError>;

    fn handle_guest_access(
        &mut self,
        _cpu: &mut dyn Cpu,
        _state: &mut KernelState,
        _address: u32,
        _access: pocket_cpu::GuestAccess,
    ) -> Result<Option<u32>, KernelError> {
        Ok(None)
    }

    /// Bind native data imports and schedule their process-attach callbacks.
    fn attach_static_imports(
        &mut self,
        _cpu: &mut dyn Cpu,
        _kernel: &mut KernelState,
    ) -> Result<Option<u32>, KernelError> {
        Ok(None)
    }

    fn continue_static_attach(
        &mut self,
        _cpu: &mut dyn Cpu,
        _kernel: &mut KernelState,
    ) -> Result<Option<u32>, KernelError> {
        Ok(None)
    }

    /// If this thunk is bound to a pure constant-return stub (i.e.
    /// the handler reads no arguments and returns a fixed `u32` in
    /// `r0`), return that constant so the kernel can patch the
    /// IAT with a `mov r0, #imm; bx lr` thunk and skip the
    /// dispatcher entirely. Default implementation returns `None`,
    /// meaning "use the regular dispatched path".
    ///
    /// Implementations MUST be deterministic for a given `thunk` —
    /// the kernel calls this exactly once per import at load time
    /// and bakes the result into the guest's IAT.
    fn constant_for(&self, _thunk: &Thunk) -> Option<u32> {
        None
    }

    fn dynamic_names(&self, _dll: &str) -> Vec<String> {
        Vec::new()
    }
}

/// Trivial dispatcher used by tests that don't need any HLE
/// surface. All imports take the standard hooked path — the
/// `dispatch` method just returns `r0 = 0` so a fall-through hit
/// is harmless.
pub struct NullDispatcher;

impl Dispatcher for NullDispatcher {
    fn dispatch(
        &mut self,
        _cpu: &mut dyn Cpu,
        _thunk: &Thunk,
        _kernel: &mut KernelState,
    ) -> Result<DispatchOutcome, KernelError> {
        Ok(DispatchOutcome::ReturnedR0(0))
    }
}

/// A DLL the guest pulled in at runtime with `LoadLibraryW`.
///
/// Resource satellites remain passive; native runtime DLLs have relocated
/// code, patched imports, and exports registered in `dynamic_exports`.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct LoadedModule {
    /// Native import edges; lifetime follows reachability from explicit loads.
    pub dependencies: Vec<u32>,
    pub attached: bool,
    /// Resource satellites retained on behalf of this module.
    pub satellites: Vec<u32>,
    /// Exact mapped ranges, including import thunks, for teardown and RAM accounting.
    pub resident_regions: Vec<(u32, u32)>,
    /// `HMODULE` handed back to the guest. Equal to [`Self::base`],
    /// which is what the real CE loader returns.
    pub handle: u32,
    /// Lower-cased file name, no directory (`pegcards.dll`).
    pub name: String,
    /// Installed WinCE path of this module.
    pub guest_path: String,
    /// Address the image was mapped at.
    pub base: u32,
    /// PE SizeOfImage copied from the loaded module header.
    pub image_size: u32,
    /// PE entry point as a guest virtual address.
    pub image_entry: u32,
    /// Flattened `.rsrc` directory of that image.
    pub resources: Vec<ResourceEntry>,
    /// Explicit `LoadLibrary` references (plus satellite owner references).
    /// Native import edges retain modules through graph reachability.
    pub refcount: u32,
}

/// Pending DLL lifetime callback, returned through its loader API thunk.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ModuleAttachFrame {
    pub sequence: Vec<u32>,
    pub cleanup: Vec<u32>,
    pub completed: Vec<u32>,
    pub result: u32,
    pub error: Option<u32>,
    pub detaching: bool,
    pub base: u32,
    pub thunk: u32,
    pub thread: usize,
    pub frame: GuestCallFrame,
}

/// Mutable kernel state that persists across calls and that handlers
/// need to read or modify. Bundled into one struct so we can hand it
/// out by `&mut` without conflicting with the immutable parts of
/// [`Process`] (image bytes, thunk table) that the run loop uses.
/// Foreground process handoff requested by a guest launcher.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ProcessLaunch {
    pub concurrent: bool,
    pub command_line: String,
    pub creation_flags: u32,
    pub call_key: Option<(usize, u32, u32)>,
    pub executable: PathBuf,
    pub guest_path: String,
    pub process_handle: u32,
    pub thread_handle: u32,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ChildProcess {
    pub thread_handle: u32,
    pub process_handle_closed: bool,
    pub thread_handle_closed: bool,
    pub exit_code: Option<u32>,
}

/// One kernel-object domain shared by a launcher and its foreground children.
#[derive(Clone)]
pub struct ProcessHandleContext {
    console: Option<console::Context>,
    display_turns: u8,
    pub table: handles::HandleTable,
    vfs_shared: vfs::VfsShared,
    registry_store: std::sync::Arc<std::sync::Mutex<registry::RegistryStore>>,
    events: shared_objects::SharedObjects<EventObject>,
    semaphores: shared_objects::SharedObjects<SemaphoreObject>,
    mutexes: shared_objects::SharedObjects<MutexObject>,
}
#[derive(Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct MutexObject {
    pub owner: Option<(u32, usize)>,
    pub depth: u32,
    pub abandoned: bool,
}

pub struct KernelState {
    pub heap: Heap,
    pub memory_division: Option<memory_division::MemoryDivision>,
    pub vfs: vfs::Vfs,
    pub internet: internet::State,
    /// Guest path reported by `GetModuleFileName{A,W}`.
    ///
    /// Real Pocket PC games routinely derive their asset paths from
    /// their own module path: they call `GetModuleFileNameW`, chop off
    /// the trailing `<exe name>` (often by subtracting the length of a
    /// hard-coded literal such as `L"SkyForceReloaded.exe"`), and
    /// append `data.pak`. A generic placeholder path therefore breaks
    /// them — the subtraction lands mid-directory and produces
    /// nonsense like `\\Programdata.pak`. Frontends set this to the
    /// install path the CAB would have used on a device.
    pub module_path: String,
    /// Only frontends with foreground handoff support may expose SD launch.
    pub process_launch_enabled: bool,
    pub pending_process_launch: Option<ProcessLaunch>,
    /// Synchronous foreground child already launched; the caller's CPU stays
    /// at its checkpoint continuation until that process has torn down.
    pub suspended_process_launch: Option<ProcessLaunch>,
    pub scheduled_process_launches: HashMap<String, (std::time::SystemTime, String)>,
    pub command_line_cache: Option<u32>,
    pub command_line: Option<String>,
    pub process_launch_results: HashMap<(usize, u32, u32), Result<u32, u32>>,
    pub child_processes: HashMap<u32, ChildProcess>,
    pub next_process_id: u32,
    pub process_exit_code: Option<u32>,
    pub main_thread: MainThreadState,
    /// Closed aliases remain as tombstones to reject stale handles.
    pub object_handles: handles::HandleTable,
    pub com: com::State,
    pub console: console::State,
    pub device_settings: device_settings::Settings,
    pub system_sounds: system_sound::SoundState,
    pub control_panel: Option<device_settings::ControlPanel>,
    pub timed_send: timed_send::State,
    pub fibers: fibers::State,
    pub ce_runtime: ce_runtime::State,
    /// Launch preference for version queries only. Never enable native CE services with it.
    pub pocketpc_version: Option<(u32, u32, u32)>,
    pub ce_version: Option<(u32, u32, u32)>,
    pub shell_registration: windowing::ShellRegistration,
    pub crypto: crypto::CryptoState,
    pub cedb: cedb::ContactStore,
    pub mapped_views: file_mapping::MappedViews,
    pub msxml: msxml::MsxmlState,
    pub random_seed: u32,
    /// Software-rendered display the GDI/GAPI handlers paint into.
    pub framebuffer: framebuffer::deferred::DeferredFramebuffer,
    /// Tracked GDI objects (DCs, bitmaps, brushes, pens, fonts).
    pub gdi: GdiState,
    /// Flat resource table for `FindResourceW` / `LoadResource`.
    pub resources: Vec<ResourceEntry>,
    /// Image base for resource RVA → VA conversion.
    pub image_base: u32,
    /// Size and entry point copied from the loaded PE header for module introspection APIs.
    pub image_size: u32,
    pub image_entry: u32,
    pub dynamic_exports: HashMap<u32, HashMap<String, u32>>,
    /// Original executable IAT, retained for binding native DLL data and functions together.
    pub image_imports: Vec<pocket_pe::ImportSymbol>,
    pub gles_local_ordinals: HashMap<String, HashMap<u16, String>>,
    pub runtime_thunks: HashMap<u32, Thunk>,
    pub module_attach_frames: Vec<ModuleAttachFrame>,
    /// Native modules referenced directly by the main image IAT.
    pub static_module_roots: Vec<u32>,
    /// DLLs that opted out of thread attach/detach callbacks; cleared on unload.
    pub disabled_dll_thread_notifications: std::collections::BTreeSet<u32>,
    pub dll_notification_frame: Option<dll_lifecycle::DllNotificationFrame>,
    pub next_module_handle: u32,
    /// DLLs the guest brought in at runtime via `LoadLibraryW`, in load
    /// order. Contains resource satellites and executable companion DLLs;
    /// HLE system DLLs use fixed synthetic handles.
    pub modules: Vec<LoadedModule>,
    /// Base address the next `LoadLibraryW` will map at. Starts at
    /// [`MODULE_REGION_BASE`] and walks up by [`MODULE_REGION_STRIDE`].
    pub next_module_base: u32,
    /// Slots returned by completed module teardown.
    pub free_module_bases: Vec<u32>,
    pub image_metadata: image_metadata::State,
    /// Host directories searched for a runtime-loaded module, most
    /// specific first. Normally just the directory the EXE came from
    /// (a bare-exe run) or the CAB extraction root, which is where a
    /// game's satellite DLLs sit next to it on a real device.
    pub module_search_dirs: Vec<PathBuf>,
    /// Set the first time `GXBeginDraw` runs. The dispatcher maps the
    /// framebuffer region into the guest VA space lazily — but that
    /// requires `&mut dyn Cpu`, which isn't available outside a call,
    /// so we let the GAPI handlers do it.
    pub fb_mapped: bool,
    /// Scanline pitch in the guest's raw framebuffer mapping. Zero means the canonical tightly packed stride.
    pub guest_fb_pitch: u32,
    /// How many frames the guest has presented by writing the raw
    /// framebuffer with a `memcpy` we caught synchronously, rather
    /// than with the plain stores that only the polling read-back in
    /// `sync_guest_framebuffer` can notice. Read by the run loop to
    /// decide how often that poll is worth running; see
    /// `PRESENT_POLL_BACKOFF`.
    pub direct_fb_frames: u64,
    /// Host publication pending after CPU scanline copies. Guest bytes and the
    /// current CPU image already contain the changes. A cold frontend publishes
    /// its first restored image independently, so this is not guest snapshot state.
    pub pending_gapi_copy: bool,
    /// Pre-allocated scratch buffer the GAPI flush uses when copying
    /// the guest-mapped framebuffer back into [`Framebuffer::pixels`].
    /// Sized to `FB_BYTES` once on first use so there is no
    /// allocation per `GXEndDraw` (which can fire 60+ times a
    /// second).
    pub gx_readback_scratch: Vec<u8>,
    /// Previous raw guest image while the polling buffer is refreshed.
    pub gx_previous_readback: Vec<u8>,
    /// Raw column-major GAPI display memory for legacy PocketPC panels.
    pub gx_layout_scratch: Vec<u8>,
    /// Physical GAPI panel layout; false preserves the linear display profile.
    pub gapi_column_major: bool,
    /// Reusable scratch buffer for guest-side bulk-memory ops
    /// (`memcpy`, `memmove`, `memcmp`, `memset`). Derby and similar
    /// games drive blits row-by-row through guest `memcpy`, hitting
    /// this path tens of thousands of times per frame. Sharing one
    /// `Vec` instead of allocating a fresh `vec![0u8; len]` per call
    /// removes the heap-allocator from the inner loop.
    pub mem_op_scratch: Vec<u8>,
    /// Second scratch buffer for ops that need to compare two
    /// guest-memory ranges (`memcmp`). Kept separate from
    /// [`Self::mem_op_scratch`] so the two can grow independently.
    pub mem_op_scratch_b: Vec<u8>,
    /// Reusable scratch buffer holding a snapshot of the source
    /// pixels for `BitBlt` / `StretchBlt`. Sharing one buffer across
    /// every blit call avoids the per-call `Vec<u8>` allocation that
    /// used to clone the entire 150 KiB framebuffer every time the
    /// game `BitBlt`-ed *from* the screen surface.
    pub bit_blt_src_scratch: Vec<u8>,
    /// Reusable scratch buffer for the host -> guest DIB section
    /// pixel encode at the end of every BitBlt to a memory DC.
    /// Sized to `dib_row_stride * height` of the bitmap being
    /// synced; encoder writes pixels in-place each frame.
    pub dib_sync_scratch: Vec<u8>,
    /// Reusable scratch buffer for reading raw guest-side DIB pixels
    /// before decoding them into the bitmap's RGB565 cache.
    pub dib_decode_scratch: Vec<u8>,
    /// Frame counter snapshot taken the last time `GXEndDraw`
    /// finished pushing pixels into the host framebuffer. If
    /// `framebuffer.frame_counter` still equals this when the next
    /// `GXBeginDraw` runs, we know no GDI handler has touched the
    /// host fb in the meantime, and we can skip the
    /// host-fb -> guest-fb copy that primes the back-buffer.
    pub gx_last_pushed_counter: u64,
    /// GXBeginDraw owns guest pixels until GXEndDraw publishes the frame.
    /// Raw framebuffer polling must not expose an unfinished GAPI draw.
    pub gx_draw_active: bool,
    /// GAPI suspension preserves the mapping and any retained draw pointer.
    pub gx_suspended: bool,
    pub gx_input_open: bool,
    /// Explicit AllKeys request, independent of GAPI input ownership.
    pub all_keys: bool,
    pub hardware_keyboard_disabled: bool,
    /// Thread that acquired the active GAPI display pointer. Another thread
    /// yielding cannot declare its unfinished draw complete.
    pub gx_draw_thread: usize,
    /// This display session has declared explicit GXEndDraw frame boundaries.
    pub gx_explicit_present: bool,
    /// Signature of sampled guest framebuffer rows from the last sync.
    pub gx_guest_signature: Option<u64>,
    /// Guest addresses of the strings `glGetString` / `eglQueryString`
    /// have handed out, keyed by the string itself. GL promises the
    /// returned pointer stays valid for the life of the context, and
    /// a renderer that queries `GL_EXTENSIONS` every frame would leak
    /// the heap dry without this cache.
    pub gles_strings: std::collections::HashMap<String, u32>,
    /// Number of synthetic `WM_PAINT` / `WM_TIMER` messages already
    /// fed to the guest. Used by `GetMessageW` / `PeekMessageW` to
    /// terminate the message loop after a configurable number of
    /// frames, so headless runs don't loop forever.
    pub synthetic_message_count: u64,
    /// Maximum synthetic frame messages to inject. `0` means
    /// unlimited.
    pub synthetic_message_budget: u64,
    /// After a fabricated PeekMessage paint, let an empty real queue reach idle.
    pub synthetic_peek_paint_yield: std::collections::HashSet<usize>,
    /// Host cooperative-scheduling hint, not guest queue state: let the first
    /// empty PM_NOREMOVE readiness query return before handing off workers.
    /// Reset on restore; no snapshot payload depends on this scheduling choice.
    pub peek_idle_observed: bool,
    /// Address of the guest's last-registered window procedure. Set
    /// by `RegisterClassW`, used by `DispatchMessageW` to trampoline
    /// into guest-side WM_PAINT / WM_KEYDOWN handlers.
    pub wnd_proc: u32,
    /// WndProc addresses keyed by the registered class name.
    pub window_class_procs: HashMap<String, u32>,
    /// `WNDCLASS::hbrBackground` of the class the guest registered.
    ///
    /// `BeginPaint` and `DefWindowProc(WM_ERASEBKGND)` use this brush
    /// when an erase is pending. An app that paints only its controls —
    /// HelloWorld draws nothing but a `STATIC` and a `BUTTON` — relies on
    /// the class brush for every other pixel.
    pub window_background: Option<u32>,
    /// Whether the next paint should erase the client area with its class
    /// background. Synthetic periodic `WM_PAINT` messages do not imply an
    /// erase; initial window painting and `InvalidateRect(..., TRUE)` do.
    pub window_background_erase_pending: bool,
    /// WndProc and CREATESTRUCT for synthetic window creation messages.
    pub pending_create: Option<(u32, u32)>,
    /// Window messages a real Pocket PC shell posts right after a
    /// top-level window is created: `WM_SIZE`, `WM_SHOWWINDOW`,
    /// `WM_ACTIVATE` and `WM_SETFOCUS`.
    ///
    /// GAPI titles gate their render loop on activation — SkyForce
    /// Reloaded only calls `GXBeginDraw` once it has seen
    /// `WM_ACTIVATE(WA_ACTIVE)` — so a queue that only ever produced
    /// `WM_PAINT` left them spinning in `PeekMessage` with a single
    /// frame on screen.
    pub pending_startup: std::collections::VecDeque<(u32, u32, u32)>,
    /// Open `FindFirstFileW` enumerations: handle -> remaining
    /// `(name, size, is_dir)` entries.
    pub find_handles: HashMap<u32, std::collections::VecDeque<vfs::FindEntry>>,
    /// Next `FindFirstFileW` handle to hand out.
    pub next_find_handle: u32,
    /// In-memory Windows CE registry. Seeded from the CAB's
    /// `_setup.xml` `Registry` section so a title finds the values its
    /// installer would have written.
    pub registry: crate::registry::Registry,
    /// Window handles and their class procedures.
    pub window_procs: HashMap<u32, u32>,
    /// Non-executable callback replaced by the most recent subclass operation.
    pub previous_window_adapters: HashMap<u32, u32>,
    /// Window handles and their user data pointers.
    pub window_userdata: HashMap<u32, u32>,
    /// Window handles and their class names.
    pub window_classes: HashMap<u32, String>,
    /// Captions supplied by CreateWindowEx/SetWindowText, never library metadata.
    pub window_titles: HashMap<u32, String>,
    pub window_class_controls: HashMap<String, controls::ControlClass>,
    pub control_class_prototypes: HashMap<(usize, u32), controls::ControlClass>,
    /// Styles, extended styles and parent handles for each top-level HWND.
    pub window_styles: HashMap<u32, (u32, u32)>,
    pub window_parents: HashMap<u32, u32>,
    /// Guest thread which created each window (zero is the main thread).
    pub window_threads: HashMap<u32, usize>,
    /// Explicit IMM associations; absent means the owning thread's default context.
    /// A stored zero means ImmAssociateContext detached the window.
    pub window_input_contexts: HashMap<u32, u32>,
    pub input_contexts: std::collections::BTreeMap<u32, usize>,
    /// USER-owned update regions live until the paired EndPaint or owner exit.
    pub paint_regions: HashMap<(usize, u32, u32), u32>,
    pub window_rects: HashMap<u32, (i32, i32, i32, i32)>,
    pub window_dcs: HashMap<u32, u32>,
    /// Visibility of real top-level window instances.
    pub window_visibility: HashMap<u32, bool>,
    /// Per-window user data used by WndProc implementations (GWL_USERDATA).
    pub window_user_data: u32,
    /// Timers keyed by (owning thread, window, ID); values are
    /// (interval in ms, host deadline, optional guest TIMERPROC).
    pub timers: HashMap<(usize, u32, u32), (u32, u64, u32)>,
    /// Host-clock deadline for the next synthetic paint message.
    pub synthetic_paint_next_ms: u64,
    /// `true` once the synthetic message pump has delivered
    /// `WM_CREATE`. Real Windows fires `WM_CREATE` synchronously
    /// from `CreateWindowExW`; we instead fire it on the very first
    /// `GetMessageW` so the guest's `WndProc` runs its window-init
    /// code (which typically calls `SetTimer`).
    pub synthetic_create_sent: bool,
    /// Set once the startup `WM_SIZE` has been handed to the guest, so
    /// the synchronous `CreateWindowExW` / `ShowWindow` sequence only
    /// runs it once.
    pub synthetic_size_sent: bool,
    /// Registers of the `CreateWindowExW` / `ShowWindow` call we
    /// interrupted to run the guest's `WndProc` synchronously. See
    /// [`CreateStage`].
    pub create_frame: Option<WindowCallbackFrame>,
    /// HWND being initialized by the current synchronous WM_CREATE callback.
    pub create_frame_hwnd: u32,
    /// Suspended outer window callbacks when a WM_CREATE creates another window.
    /// Each entry preserves the outer API continuation, callback kind and HWND.
    pub create_frame_stack: Vec<(WindowCallbackFrame, CreateStage, u32)>,
    /// CREATESTRUCT buffers owned by synchronous (thread, saved SP, HWND) callbacks.
    pub window_create_scratch: HashMap<(usize, u32, u32), u32>,
    /// Which leg of the synchronous window-creation message sequence is
    /// in flight inside the guest `WndProc`.
    pub create_stage: CreateStage,
    /// Registers of the `CreateDialogIndirectParamW` call we interrupted
    /// to deliver `WM_INITDIALOG` to the guest's `DialogProc`. Same
    /// round-trip idiom as [`create_frame`](Self::create_frame): the
    /// dialog HWND is only returned to the caller once the callback
    /// unwinds, otherwise the caller stores the callback's `BOOL`.
    pub dialog_frame: Option<GuestCallFrame>,
    /// Modeless dialogs can create more dialogs during WM_INITDIALOG.
    pub dialog_frame_hwnd: u32,
    pub active_window: u32,
    pub window_ids: HashMap<u32, u32>,
    pub serial_ports: HashMap<u32, serial::Port>,
    pub scroll_info: HashMap<(u32, u32), [i32; 5]>,
    pub window_extra: HashMap<(u32, i32), u32>,
    pub dialog_default_frames: Vec<(usize, u32, GuestCallFrame)>,
    pub dialog_frame_stack: Vec<(GuestCallFrame, u32)>,
    /// Dialog continuations parked with their owning guest thread.
    pub parked_dialog_callbacks: HashMap<usize, DialogCallbackState>,
    pub window_destroy_frames: Vec<WindowDestroyFrame>,
    pub control_notify_frames: Vec<ControlNotifyFrame>,
    /// Synchronous SHRecognizeGesture notification continuations.
    pub gesture_frames: Vec<(usize, u32, GuestCallFrame, u32)>,
    pub dialog_key_frames: Vec<DialogKeyFrame>,
    pub accelerator_frames: Vec<(usize, u32, GuestCallFrame)>,
    pub shell_status: Option<u32>,
    /// Per-thread DispatchMessageW continuations. A worker may run while
    /// another thread is inside WndProc; its callback return must restore
    /// only its own arguments/stack, never another thread's continuation.
    pub message_frames: HashMap<usize, Vec<DispatchMessageFrame>>,
    pub notify_message_frames: Vec<NotifyMessageFrame>,
    /// Bottom status bar created via commctrl's `CreateStatusWindowW`.
    ///
    /// Pocket PC apps get a real shell-drawn bar here; PocketHLE has no
    /// shell, so we keep the text the guest pushes at it via
    /// `SB_SETTEXT` and paint it ourselves at the bottom of the screen.
    /// `None` until the guest actually asks for a status window.
    pub status_bar: Option<StatusBar>,
    /// Built-in child controls (`BUTTON`, `EDIT`, `STATIC`) the guest
    /// created through `CreateWindowExW`.
    ///
    /// On a device these window classes live inside coredll: the OS owns
    /// their pixels, their text and their focus, and turns a tap into a
    /// `WM_COMMAND` for the parent. The application never draws them, so
    /// neither can we leave them to the guest — see [`controls`].
    pub controls: controls::Controls,
    pub clipboard: clipboard::Clipboard,
    pub window_aux: window_aux::WindowAux,
    pub property_sheets: property_sheets::State,
    /// The modal message box currently on screen, if any.
    ///
    /// `MessageBoxW` does not return until the user has answered, so the
    /// guest is parked inside its own API thunk while this is `Some` and
    /// every stylus event goes to the box instead of to the application —
    /// see [`msgbox`]. It lives beside [`KernelState::controls`] rather
    /// than inside them because it is not a child of the guest's window:
    /// it owns its own frame, its own caption bar and the input focus.
    pub modal: Option<msgbox::MessageBox>,
    pub shell_keyboard: shell_keyboard::ShellKeyboard,
    pub local_document: Option<Box<local_document::Document>>,
    /// Re-dispatch counter for the parked `MessageBoxW`.
    ///
    /// A modal box on a device waits forever, which is right in front of
    /// a user and wrong in a headless `--max-frames` run where nobody can
    /// answer. This cap keeps the test suite finite without visibly
    /// rushing an interactive session.
    pub message_box_spins: u32,
    pub outbound_sms: Option<sms::Pending>,
    /// The modal dialog a `DialogBoxIndirectParamW` is currently running,
    /// if any.
    ///
    /// `DialogBox*` blocks exactly as `MessageBoxW` does — it does not
    /// return until the dialog calls `EndDialog` — so the same parking
    /// trick applies: the guest sits in its own API thunk pumping the
    /// dialog while the host presents frames. `Some(result)` in the inner
    /// option is `EndDialog`'s `nResult`, which becomes the blocking
    /// call's return value.
    pub modal_dialog: Option<ModalDialog>,
    /// Input events queued by the host frontend (mouse / D-pad /
    /// keyboard). Drained by `GetMessageW` / `PeekMessageW` before
    /// any synthetic timer / paint message is fabricated, so real
    /// user input always wins over the synthetic pump.
    pub pending_input: VecDeque<InputEvent>,
    pub stylus_stick: stylus_stick::StylusStick,
    pub touch_steering: touch_steering::TouchSteering,
    /// Supply HTC accelerometer readings from the display-relative direction keys.
    pub virtual_tilt_axes: Option<accelerometer::TiltAxes>,
    /// Physical motion is routed to host directional keys instead of guest sensors.
    pub accelerometer_to_arrows: bool,
    /// Set once the guest has fetched the GAPI key list through
    /// `GXGetDefaultKeys`. Such a guest only reacts to the virtual keys
    /// that table names, so the host's confirm key has to be delivered
    /// as `vkA` — see [`gapi::remap_host_key`].
    pub gapi_keys_queried: bool,
    /// Hardware action key advertised by GAPI. Legacy/Gizmondo keeps 0xD1;
    /// Pocket PC uses the physical D-pad select key VK_RETURN.
    pub pocketpc_processor: Option<processor_info::PocketPcProcessor>,
    pub gapi_action_key: u16,
    /// Message previewed by `PeekMessageW` with PM_NOREMOVE. The next
    /// `GetMessageW` must return the same message instead of advancing
    /// the synthetic queue a second time. Carries the target `hwnd`
    /// alongside the message so a dialog control's `WM_COMMAND` is
    /// still addressed to its own dialog when it is replayed.
    pub pending_message: Option<(u32, u32, u32, u32)>,
    /// Cooperative guest threads created through `CreateThread`. The host
    /// scheduler runs one ready thread at a time between API boundaries.
    pub threads: Vec<GuestThread>,
    /// `CreateEventW` objects keyed by the fake handle we handed the
    /// guest. See [`EventObject`].
    pub events: shared_objects::SharedObjects<EventObject>,
    /// CreateSemaphoreW objects keyed by the fake handle we handed the
    /// guest. See [`SemaphoreObject`].
    pub semaphores: shared_objects::SharedObjects<SemaphoreObject>,
    pub mutexes: shared_objects::SharedObjects<MutexObject>,
    /// Index of the thread whose register context is currently active.
    pub current_thread: usize,
    /// Last-error values are isolated by guest thread, including main (0).
    thread_last_errors: HashMap<usize, u32>,
    /// WinCE access keys set by individual guest threads.
    pub thread_proc_permissions: HashMap<usize, u32>,
    /// Winsock errors belong to the calling thread and survive status reads.
    pub legacy_winsock: desktop_services::LegacyWinsock,
    pub ipv4: ipv4::State,
    pub local_streams: Option<local_stream::Network>,
    /// Live host transport, rebound on attachment and never serialized.
    pub dock_link: std::sync::OnceLock<local_stream::DockLink>,
    pub notification_icons: HashMap<(u32, u32), desktop_services::NotificationIcon>,
    winsock_last_errors: HashMap<usize, u32>,
    pub crt_new_handler: u32,
    pub crt_new_mode: u32,
    pub cpp_new_handler: u32,
    /// Next worker index to consider at a cooperative scheduling point.
    pub worker_schedule_cursor: usize,
    /// Workers already run since the main thread last yielded.
    pub worker_round_seen: Vec<usize>,
    pub worker_preempt_after_ms: u64,
    /// Finite wait deadlines keyed by guest thread, API thunk and caller SP.
    /// Re-entering a blocked call must not restart its timeout.
    pub wait_deadlines: HashMap<(usize, u32, u32), u64>,
    /// Yield the host thread after dropping the shared execution gate.
    pub wait_retry_delay: Option<std::time::Duration>,
    pub guest_fpscr: HashMap<usize, u32>,
    pub guest_nonvolatile_vfp: HashMap<usize, [u64; 8]>,
    pub timer_period_requests: std::collections::BTreeMap<u32, u32>,
    /// Critical section address -> (owning guest thread index, recursion depth).
    pub critical_sections: HashMap<u32, (usize, u32)>,
    /// Current state of the Pocket PC virtual keys.
    pub pressed_keys: [bool; 256],
    pub async_keys: async_keys::AsyncKeys,
    /// Virtual keys the host is holding down, oldest press first.
    ///
    /// A host frontend sends one `KeyDown` when the user presses a key
    /// and one `KeyUp` when they let go, so without this the guest sees
    /// a single `WM_KEYDOWN` no matter how long the key is held. A real
    /// Pocket PC keypad auto-repeats, and a game that steers from
    /// `WM_KEYDOWN` rather than `GetAsyncKeyState` therefore moved
    /// exactly one step per press — fine for a menu, unplayable in
    /// JumpyBall. The pump in `pocket-winceapi::coredll` walks this
    /// list to fabricate the repeats.
    held_keys: Vec<u16>,
    /// Monotonic-ms deadline for the next fabricated key repeat.
    /// `None` means nothing is held, so no repeat is pending.
    key_repeat_next_ms: Option<u64>,
    /// Round-robin cursor into [`Self::held_keys`], so two keys held at
    /// once (diagonal on the D-pad) each get their share of repeats
    /// instead of the first one starving the second.
    key_repeat_cursor: usize,
    /// Set by the host frontend to ask the run loop to stop cleanly
    /// at the next slice boundary. Used by the desktop GUI's "Back to
    /// library" button so the user can interrupt a running game.
    pub should_stop: bool,
    /// Bitset of TLS slots that have been handed out by `TlsAlloc`.
    /// Bit `i` set means slot `i` is currently in use. Real WinCE
    /// would track this in the per-process kdata `aTlsSlotsUsed`
    /// bitmap; we mirror it here so `TlsAlloc` / `TlsFree` are well
    /// defined. Storage for the slot *values* lives in guest memory
    /// at [`USER_KDATA_TLS_ARRAY_VA`] so the guest can reach them
    /// through the `lpvTls` pointer in the user kdata page.
    tls_slots_used: u64,
    /// Owner of the active guest KData TLS window; other threads are saved.
    tls_owner: usize,
    inline_kernel_ids: Option<(u32, u32)>,
    thread_tls: HashMap<usize, [u32; TLS_SLOT_COUNT as usize]>,
    /// In-progress per-thunk re-entry frames for the C++ vector
    /// constructor / destructor iterators (`??_L` / `??_M`).
    ///
    /// The MSVC ARM CE CRT implements `??_L` as a host-callable
    /// `for (i=0..N) pCtor(p+i*size);` loop. PocketHLE has no way
    /// to call back into guest code N times from a single Rust
    /// dispatch, so we instead drive the loop one element per
    /// `JumpTo` round-trip: the handler stashes the iteration state
    /// here, sets `LR = ??_L thunk_va` and `JumpTo = pCtor`, and the
    /// guest's `bx lr` brings us back to the same handler for the
    /// next iteration.
    ///
    /// Element constructors regularly start their own array —
    /// Zuma's board holds two sub-boards that each hold 200 balls —
    /// so `??_L` re-enters itself while an outer iteration is still
    /// in flight. The in-flight iterations therefore form a stack,
    /// with the innermost one on top; see
    /// [`VectorIterFrame::sp_at_call`] for how a nested call is told
    /// apart from a callback returning into the thunk.
    pub vector_iter_stack: Vec<VectorIterFrame>,
    /// In-flight `qsort` calls, keyed the same way as
    /// [`Self::vector_iter_stack`]. `qsort`'s comparison function
    /// also lives in guest code, so the sort has to be driven one
    /// comparison per `JumpTo` round-trip — see [`QsortFrame`].
    pub qsort_frames: HashMap<u32, QsortFrame>,
    /// Where `strtok` resumes when it is called with a NULL string.
    ///
    /// The CRT keeps this position in per-thread state and a guest
    /// tokenising in a loop depends on it surviving between calls, so
    /// there is nowhere else it can live. `0` means the scan is
    /// finished — the next NULL-string call returns NULL.
    pub strtok_pos: u32,
    /// Cached `__security_cookie` value handed out by
    /// `__security_gen_cookie`. Generated lazily the first time the
    /// guest calls the export, then returned for every subsequent
    /// call so that the guest's `__security_cookie` global stays in
    /// sync with the per-function epilogue's stored copy. Real
    /// coredll uses a one-shot `__security_init_cookie` for the same
    /// reason; behaviourally we are equivalent.
    pub security_cookie: u32,
    /// Real-time PCM output. Lazily started by `waveOutOpen` /
    /// `PlaySound` / similar so a headless run that never asks for
    /// audio doesn't open the host device. Falls back to a silent
    /// in-memory ring buffer when the `audio-cpal` feature is off.
    pub audio: AudioEngine,
    /// Tracks `waveOut*` and `PlaySound*` PCM headers the guest is
    /// asking us to play. Maps a fake handle (returned to the guest)
    /// to the format it was opened with. The headers themselves
    /// arrive through `waveOutWrite` and we copy the i16 samples
    /// into [`AudioEngine`] right then.
    pub wave_out_format: GuestFormat,
    /// Buffer-done bookkeeping for the emulated `waveOut` device.
    pub multimedia_timer_joins: HashMap<(usize, u32, u32), u32>,
    pub multimedia_timers: HashMap<u32, MultimediaTimer>,
    pub wave_out: WaveOutState,
    /// Clips and mixer settings for `hss.dll`. Independent of
    /// [`Self::wave_out`]: HSS games talk to the library's C++ classes
    /// and never touch `waveOut` themselves.
    pub hss: HssState,
    /// Host-side gzip file table backing the `alib.dll` HLE
    /// (`gzopen` / `gzread` / `gzseek` / `gzclose`). Rayman Ultimate
    /// loads every map asset through these imports.
    pub gz_files: crate::gz::GzFiles,
    pub zlib_streams: crate::zlib::ZlibStreams,
    /// One-byte CRT pushback, separate from raw Win32 file I/O.
    pub crt_pushback: HashMap<u32, u8>,
    /// Sticky CRT FILE error indicators; EOF is not an I/O error.
    pub crt_stream_errors: std::collections::HashSet<u32>,
    /// FILE streams that attempted to read beyond the last byte.
    pub crt_stream_eof: std::collections::HashSet<u32>,
    pub sdl: crate::sdl::SdlState,
    /// Messages posted with `PostMessageW` (and the `MM_WOM_DONE`
    /// notifications we synthesise for `waveOut`), waiting to be
    /// handed to the guest by `GetMessageW` / `PeekMessageW`.
    /// `(hwnd, msg, wparam, lparam)`.
    pub posted_messages: VecDeque<(u32, u32, u32, u32)>,
    pub msg_queues: HashMap<u32, MsgQueue>,
    pub next_msg_queue_handle: u32,
    pub registry_notifications: registry::QueueNotifications,
    pub power_notifications: power::Notifications,
    /// Device-interface registrations, keyed by notification handle.
    pub device_notification_queues: HashMap<u32, u32>,
    pub next_device_notification: u32,
    pub battery_alerts: power::GizmondoAlerts,
    /// Per-menu table of `(item_id -> flags)`. We track the flags so
    /// that `CheckMenuItem`/`GetMenuState` round-trip the previously
    /// set state instead of always returning the same constant —
    /// PPcAtaxx and similar games rely on the previous value to
    /// implement toggle semantics.
    pub menus: HashMap<u32, HashMap<u32, u32>>,
    pub menu_items: HashMap<u32, Vec<MenuItem>>,
    pub window_menus: HashMap<u32, u32>,
    /// Next menu handle to hand out from `LoadMenuW` / `CreateMenu`.
    /// Starts in the same `0xDEAD_xxxx` range as the rest of the
    /// synthetic handles so logs stay legible.
    pub next_menu_handle: u32,
    /// Per-`HMENU` map of position -> sub-menu handle. Pocket PC
    /// games call `GetSubMenu` repeatedly with the same `(menu, pos)`
    /// pair and expect the result to compare equal across calls;
    /// this caches the synthetic sub-menu we hand back so the
    /// invariant holds.
    pub sub_menus: HashMap<(u32, u32), u32>,
}

/// Main thread state is independent of the process and of worker return frames.
#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct MainThreadState {
    /// The mapping is released at thread exit; exit status outlives it.
    pub stack_region: Option<(u32, u32)>,
    pub exit_code: Option<u32>,
    pub suspend_count: u32,
    pub last_exit_code: Option<u32>,
    pub saved_regs: Option<[u32; 17]>,
}

impl KernelState {
    // Only filter events appended by the frontend. Guest keybd_event and
    // SIP input already queued by WinCE must survive hardware disablement.
    fn poll_host_input(&mut self, hook: &mut dyn FrameHook) -> FrameAction {
        if !self.hardware_keyboard_disabled {
            return hook.on_frame(self);
        }
        let queued = self.pending_input.len();
        let action = hook.on_frame(self);
        let mut i = 0;
        self.pending_input.retain(|event| {
            i += 1;
            // Deliver releases so a key pressed before disable cannot stick.
            i <= queued
                || !matches!(
                    event,
                    InputEvent::KeyDown { .. } | InputEvent::HotKey { down: true, .. }
                )
        });
        action
    }

    pub fn captures_all_keys(&self) -> bool {
        self.all_keys || (self.gx_input_open && !self.gx_suspended)
    }

    /// The selected platform identity is process-local and survives snapshots.
    pub fn is_gizmondo(&self) -> bool {
        matches!(
            self.registry.value(r"HKLM\System\Platform", "PlatformType"),
            Some(registry::RegistryValue::Sz(name)) if name.eq_ignore_ascii_case("Gizmondo Terminal")
        )
    }

    /// Host presentation/checkpoint work is not guest CPU time. Otherwise a
    /// worker resumed on an API thunk can lose every turn before dispatching it.
    fn exclude_frontend_time(&mut self, started: std::time::Instant) {
        if self.worker_preempt_after_ms != 0 {
            let elapsed = started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
            self.worker_preempt_after_ms = self.worker_preempt_after_ms.saturating_add(elapsed);
        }
    }

    /// Discard input and repeats when this process loses or regains focus.
    pub fn reset_foreground_input(&mut self) {
        // Presentation-owned presses must not become a completed caption/Close
        // click when foreground ownership or a snapshot resets held inputs.
        self.window_aux.classic.pressed = None;
        self.window_aux.classic.drag = None;
        self.controls.cancel_capture();
        self.gdi.shell_menus.close_capture = None;
        self.async_keys
            .sync(&self.pending_input, self.gapi_action_key != gapi::VK_RETURN);
        let display_turns = self.async_keys.display_turns;
        self.pending_input.clear();
        if let Some(up) = self.stylus_stick.cancel() {
            self.pending_input.push_back(up);
        }
        self.pressed_keys.fill(false);
        self.async_keys = Default::default();
        self.async_keys.display_turns = display_turns;
        self.held_keys.clear();
        self.window_aux.held_hotkeys.clear();
        self.key_repeat_next_ms = None;
        self.key_repeat_cursor = 0;
    }

    /// Observe each host input once, whether queried asynchronously or removed by a pump.
    pub fn pop_pending_input(&mut self) -> Option<InputEvent> {
        self.async_keys
            .sync(&self.pending_input, self.gapi_action_key != gapi::VK_RETURN);
        let event = self.pending_input.pop_front();
        if event.is_some() {
            self.async_keys.removed();
        }
        event
    }
    pub fn remove_pending_input(&mut self, index: usize) -> Option<InputEvent> {
        self.async_keys
            .sync(&self.pending_input, self.gapi_action_key != gapi::VK_RETURN);
        let event = self.pending_input.remove(index);
        if event.is_some() {
            self.async_keys.removed();
        }
        event
    }
    pub fn requeue_pending_front(&mut self, event: InputEvent) {
        self.pending_input.push_front(event);
        self.async_keys.requeued_front();
    }

    pub fn switch_dialog_callbacks(&mut self, next: usize) {
        if next != self.current_thread {
            // A WM_INITDIALOG or DefDlgProc callback may load resources for seconds.
            // Park its continuation with its owner so audio workers can run, and
            // another thread cannot consume its return frame or nested dialog stack.
            let current = DialogCallbackState {
                frame: self.dialog_frame.take(),
                hwnd: std::mem::take(&mut self.dialog_frame_hwnd),
                stack: std::mem::take(&mut self.dialog_frame_stack),
                defaults: std::mem::take(&mut self.dialog_default_frames),
            };
            self.parked_dialog_callbacks
                .insert(self.current_thread, current);
            let resumed = self
                .parked_dialog_callbacks
                .remove(&next)
                .unwrap_or_default();
            self.dialog_frame = resumed.frame;
            self.dialog_frame_hwnd = resumed.hwnd;
            self.dialog_frame_stack = resumed.stack;
            self.dialog_default_frames = resumed.defaults;
        }
    }

    /// A modal loop may dispatch again inside its caller's WndProc. Only
    /// the matching stack level is a return; a deeper call is a new frame.
    pub fn take_message_return(&mut self, owner: usize, sp: u32) -> Option<DispatchMessageFrame> {
        let frames = self.message_frames.get_mut(&owner)?;
        if frames.last()?.sp != sp {
            return None;
        }
        let frame = frames.pop();
        if frames.is_empty() {
            self.message_frames.remove(&owner);
        }
        frame
    }

    /// Colors writes the shared device registry from its own brightness slider.
    pub fn sync_power_notifications(&mut self) {
        self.registry_notifications
            .deliver(&self.registry, &mut self.msg_queues);
        if !self.power_notifications.is_empty() || !self.battery_alerts.is_empty() {
            let current = power::status(false);
            self.power_notifications
                .deliver(&mut self.msg_queues, current);
            if self.wnd_proc != 0 {
                self.battery_alerts
                    .deliver(&mut self.posted_messages, current);
            }
        }
    }
    /// Publish a host-only overlay/rotation change without claiming that GDI
    /// wrote new pixels. Raw framebuffer polling must remain enabled when the
    /// guest buffer was current; a pending real host draw must stay pending.
    pub fn invalidate_presentation(&mut self) {
        let guest_current = self.gx_last_pushed_counter == self.framebuffer.frame_counter;
        self.framebuffer.mark_dirty();
        if guest_current {
            self.gx_last_pushed_counter = self.framebuffer.frame_counter;
        }
    }

    pub fn sync_backlight(&mut self) {
        let level = match self
            .registry
            .value(r"HKCU\ControlPanel\Backlight", "OnLevel")
        {
            Some(crate::registry::RegistryValue::Dword(level)) => level,
            _ => 11,
        };
        let guest_current = self.gx_last_pushed_counter == self.framebuffer.frame_counter;
        self.framebuffer.set_backlight_level(level);
        if guest_current {
            self.gx_last_pushed_counter = self.framebuffer.frame_counter;
        }
    }

    fn ce_wake_input_count(&self) -> usize {
        self.pending_input
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    InputEvent::KeyDown { .. }
                        | InputEvent::PointerDown { .. }
                        | InputEvent::Text { .. }
                )
            })
            .count()
    }
    pub fn begin_ce_suspend(&mut self) -> Result<u64, KernelError> {
        let g = self
            .object_handles
            .services
            .suspend(self.object_handles.process_id())
            .map_err(|e| KernelError::Dispatch(format!("device suspend: {e}")))?;
        self.ce_runtime.suspend_observation = Some((g, self.ce_wake_input_count()));
        Ok(g)
    }
    fn poll_ce_suspend_input(&mut self) -> Result<bool, KernelError> {
        let g = self.object_handles.services.suspended_generation();
        if g == 0 {
            if self.ce_runtime.suspend_observation.take().is_some() {
                self.power_notifications
                    .deliver_resume(&mut self.msg_queues);
            }
            return Ok(false);
        }
        let n = self.ce_wake_input_count();
        if self
            .ce_runtime
            .suspend_observation
            .is_some_and(|(old, before)| old == g && n > before)
        {
            self.object_handles
                .services
                .wake()
                .map_err(|e| KernelError::Dispatch(format!("device wake: {e}")))?;
            self.ce_runtime.suspend_observation = None;
            self.power_notifications
                .deliver_resume(&mut self.msg_queues);
        } else {
            self.ce_runtime.suspend_observation = Some((g, n));
        }
        Ok(self.object_handles.services.suspended_generation() != 0)
    }
    pub fn take_process_launch(&mut self) -> Option<ProcessLaunch> {
        if self.pending_process_launch.is_some() {
            return self.pending_process_launch.take();
        }
        if self.object_handles.services.has_notifications() {
            for _ in 0..64 {
                let request = match self.object_handles.services.pending_event() {
                    Ok(request) => request,
                    Err(error) => {
                        log::error!("CE notification queue failed: {error}");
                        break;
                    }
                };
                let Some((guest_path, command_line)) = request else {
                    break;
                };
                if let Some(name) = ce_services::Context::named_event(&guest_path) {
                    self.signal_notification_event(name);
                    if let Err(e) = self.object_handles.services.consume_event() {
                        log::error!("CE notification commit failed: {e}");
                    }
                    continue;
                }
                if !self.process_launch_enabled {
                    break;
                }
                let Some(executable) = self.vfs.resolve(&guest_path).filter(|p| p.is_file()) else {
                    log::warn!("CE notification executable unavailable: {guest_path:?}");
                    if let Err(e) = self.object_handles.services.consume_event() {
                        log::error!("CE notification commit failed: {e}");
                    }
                    continue;
                };
                let Some((process_handle, table)) = self.object_handles.new_child() else {
                    break;
                };
                table.hold_start();
                if let Err(e) = self.object_handles.services.consume_event() {
                    table.mark_inactive();
                    log::error!("CE notification commit failed: {e}");
                    break;
                }
                return Some(ProcessLaunch {
                    concurrent: true,
                    command_line,
                    creation_flags: 0,
                    call_key: None,
                    executable,
                    guest_path,
                    process_handle,
                    thread_handle: process_handle + 1,
                });
            }
        }
        if self.scheduled_process_launches.is_empty() {
            return None;
        }
        let now = match self.object_handles.services.utc_now() {
            Ok(t) => t,
            Err(e) => {
                log::error!("CE notification clock unavailable: {e}");
                return None;
            }
        };
        self.take_scheduled_process_launch(now)
    }

    fn signal_notification_event(&mut self, name: &str) {
        if let Some(handles::HandleObject::Event(id)) = self.object_handles.named(name) {
            if let Some(mut event) = self.events.get_mut(&id) {
                event.signalled = true;
            }
        }
    }

    /// Drain one expired notification. Named targets signal the device event
    /// namespace, while executable targets use the guest process runner.
    pub fn take_scheduled_process_launch(
        &mut self,
        now: std::time::SystemTime,
    ) -> Option<ProcessLaunch> {
        let (key, _) = self
            .scheduled_process_launches
            .iter()
            .filter(|(_, (deadline, _))| *deadline <= now)
            .min_by_key(|(key, (deadline, _))| (*deadline, *key))?;
        let key = key.clone();
        let (_, guest_path) = self.scheduled_process_launches.remove(&key)?;
        if let Some(name) = ce_services::Context::named_event(&guest_path) {
            self.signal_notification_event(name);
            return None;
        }
        let Some(executable) = self.vfs.resolve(&guest_path).filter(|path| path.is_file()) else {
            log::debug!("CeRunAppAtTime: scheduled executable unavailable: {guest_path:?}");
            return None;
        };
        let Some((process_handle, table)) = self.object_handles.new_child() else {
            log::warn!("CeRunAppAtTime: could not allocate a guest process for {guest_path:?}");
            return None;
        };
        table.hold_start();
        Some(ProcessLaunch {
            concurrent: true,
            command_line: "AppRunAtTime".into(),
            creation_flags: 0,
            call_key: None,
            executable,
            guest_path,
            process_handle,
            thread_handle: process_handle + 1,
        })
    }

    /// Allocator APIs must not recycle a block whose lifetime belongs to USER.
    pub fn owns_system_block(&self, pointer: u32) -> bool {
        self.gdi.resource_strings.values().any(|p| *p == pointer)
            || self.com.owns(pointer)
            || self.clipboard.owns(pointer)
            || self.window_aux.owns(pointer)
            || self.property_sheets.pages.contains_key(&pointer)
            || self.property_sheets.sheets.contains_key(&pointer)
            || self.controls.owns_updown_scratch(pointer)
            || self.controls.owns_common_scratch(pointer)
            || (self.heap.msize(pointer) == Some(cedb::notifications::EXTENDED_SIZE)
                && self.object_handles.owns_cedb_allocation(pointer))
    }

    pub fn child_handle_context(&mut self, handle: u32) -> Option<ProcessHandleContext> {
        self.publish_handles();
        self.async_keys
            .sync(&self.pending_input, self.gapi_action_key != gapi::VK_RETURN);
        Some(ProcessHandleContext {
            console: Some(self.console_context()),
            display_turns: self.async_keys.display_turns,
            table: self.object_handles.child(handle)?,
            vfs_shared: self.vfs.shared_context(),
            registry_store: self.registry.store.clone(),
            events: self.events.clone(),
            semaphores: self.semaphores.clone(),
            mutexes: self.mutexes.clone(),
        })
    }
    pub fn clear_outbound_sms(&mut self) {
        if let Some(pending) = self.outbound_sms.take() {
            self.wait_deadlines.remove(&pending.caller);
        }
    }

    pub fn reclaim_finished_stacks(&mut self, cpu: &mut dyn Cpu) -> Result<(), KernelError> {
        self.reclaim_finished_tls();
        if self.console.callback.is_some_and(|(thread, _, _, frame)| {
            !self
                .dynamic_exports
                .values()
                .any(|e| e.values().any(|p| *p == frame))
                || if thread == 0 {
                    self.main_thread.exit_code.is_some()
                } else {
                    self.threads
                        .get(thread - 1)
                        .is_none_or(|t| t.exit_code.is_some())
                }
        }) {
            self.console.callback = None;
        }

        // An interrupted guest enumeration owns its scratch buffer. Retire it
        // with its thread even if other threads keep the process alive.
        let main_finished = self.main_thread.exit_code.is_some();
        if !main_finished && !self.threads.iter().any(|thread| thread.finished) {
            // A nonlocal return can abandon a popup in a still-live thread.
            self.gdi.reap_popup(&self.heap, |_| false);
            return Ok(());
        }
        let finished_threads: std::collections::HashSet<_> = self
            .threads
            .iter()
            .enumerate()
            .filter_map(|(i, t)| t.finished.then_some(i + 1))
            .chain(main_finished.then_some(0))
            .collect();
        let finished = |thread: usize| finished_threads.contains(&thread);
        if self
            .modal
            .as_ref()
            .is_some_and(|m| finished(m.interaction.owner.0))
        {
            self.modal = None;
            self.message_box_spins = 0;
            self.framebuffer.mark_dirty();
        }
        self.vfs.retire_copies(finished);
        if self
            .outbound_sms
            .as_ref()
            .is_some_and(|sms| finished(sms.caller.0))
        {
            self.clear_outbound_sms();
        }
        self.object_handles
            .with_clipboard(|clipboard, pid| clipboard.reap_threads(pid, finished))?;
        // Only a newly terminated thread can own abandoned callbacks. Avoid
        // scanning export tables on ordinary CPU slices or allocator calls.
        let finished_fibers: std::collections::HashSet<_> = self
            .fibers
            .active
            .keys()
            .copied()
            .filter(|thread| finished(*thread))
            .collect();
        let process_finished = main_finished && self.threads.iter().all(|thread| thread.finished);
        if !finished_fibers.is_empty()
            || (main_finished && self.main_thread.stack_region.is_some())
            || self
                .threads
                .iter()
                .any(|t| t.finished && t.stack_region.is_some())
        {
            callback_frame::retire(cpu, &mut self.heap, &mut self.dynamic_exports, finished)?;
            if matches!(self.ce_version, Some((2, 11, _) | (3, _, _))) {
                self.object_handles
                    .services
                    .reap_shell_calls(self.object_handles.process_id(), finished);
            }
        }
        self.fibers.retire(
            &mut self.heap,
            cpu,
            |thread| finished_fibers.contains(&thread),
            process_finished,
        )?;
        self.gdi.reap_popup(&self.heap, finished);
        self.system_sounds.waits.retain(|w| !finished(w.thread));
        self.ce_runtime
            .power_calls
            .retain(|(t, _, _), _| !finished(*t));
        self.com
            .retire_threads(&mut self.heap, &mut self.dynamic_exports, finished);
        let wake = self
            .timed_send
            .retire(|thread, _| finished(thread), finished);
        self.wait_deadlines.retain(|key, _| !finished(key.0));
        self.ipv4.retire_threads(finished);

        self.window_aux.retire_threads(&mut self.heap, finished);
        self.reclaim_finished_windows(finished)?;
        self.controls
            .retire_common_frames(&mut self.heap, |f| !finished(f.thread));
        self.controls
            .retire_updown_frames(&mut self.heap, |f| !finished(f.thread));
        self.notify_message_frames
            .retain(|frame| !finished(frame.thread));
        let heap = &mut self.heap;
        self.gdi.font_enum_frames.retain(|frame| {
            if finished(frame.thread) {
                heap.free(frame.scratch);
                false
            } else {
                true
            }
        });
        let dead_host_buffers: Vec<_> = self
            .legacy_winsock
            .hostent_buffers
            .keys()
            .copied()
            .filter(|&thread| {
                if thread == 0 {
                    self.main_thread.exit_code.is_some()
                } else {
                    self.threads.get(thread - 1).is_some_and(|t| t.finished)
                }
            })
            .collect();
        for thread in dead_host_buffers {
            if let Some(p) = self.legacy_winsock.hostent_buffers.remove(&thread) {
                self.heap.free(p);
            }
        }
        let mut retired = Vec::new();
        if self.main_thread.exit_code.is_some() {
            if let Some((base, size)) = self.main_thread.stack_region {
                self.object_handles
                    .set_exit(Some(0), self.main_thread.exit_code.unwrap());
                retired.push(0);
                cpu.unmap_region(base, size)?;
                self.heap.release_resident(base, size);
                self.main_thread.stack_region = None;
            }
        }
        for (index, thread) in self.threads.iter_mut().enumerate() {
            if !thread.finished {
                continue;
            }
            if let Some((base, size, private)) = thread.stack_region {
                self.object_handles
                    .set_exit(Some(index + 1), thread.exit_code.unwrap_or(0));
                retired.push(index + 1);
                if private {
                    self.heap.release_stack(base, size);
                } else {
                    cpu.unmap_region(base, size)?;
                    self.heap.release_resident(base, size);
                }
                thread.stack_region = None;
            }
        }
        if !retired.is_empty() {
            self.accelerator_frames
                .retain(|(thread, _, _)| !retired.contains(thread));
            let pid = self.object_handles.process_id();
            self.mutexes.retain(|_, mutex| {
                if mutex
                    .owner
                    .is_some_and(|(owner, index)| owner == pid && retired.contains(&index))
                {
                    mutex.owner = None;
                    mutex.depth = 0;
                    mutex.abandoned = true;
                }
                true
            });
        }
        let dead_calls: Vec<_> = self
            .process_launch_results
            .keys()
            .copied()
            .filter(|(thread, _, _)| {
                if *thread == 0 {
                    self.main_thread.exit_code.is_some()
                } else {
                    self.threads.get(*thread - 1).is_some_and(|t| t.finished)
                }
            })
            .collect();
        for key in dead_calls {
            if let Some(Ok(handle)) = self.process_launch_results.remove(&key) {
                if let Some(table) = self.object_handles.child(handle) {
                    table.terminate_remote_process(table.process_id(), 0xc0000001);
                    table.allow_start();
                }
            }
        }
        for key in wake {
            if let Some(t) = key.0.checked_sub(1).and_then(|i| self.threads.get_mut(i)) {
                t.sleep_until_ms = 0;
            }
            if let Some(d) = self.wait_deadlines.get_mut(&key) {
                *d = 0;
            }
        }

        Ok(())
    }
    pub fn attach_handle_context(
        &mut self,
        context: ProcessHandleContext,
    ) -> Result<(), KernelError> {
        self.async_keys.display_turns = context.display_turns;
        self.vfs.attach_shared_context(context.vfs_shared);
        // Registry values belong to the device; handles and overrides stay local.
        self.registry.store = context.registry_store;
        self.object_handles = context.table;
        self.object_handles
            .set_process_version(self.image_metadata.process_version)
            .map_err(KernelError::Dispatch)?;
        self.events = context.events;
        self.semaphores = context.semaphores;
        self.mutexes = context.mutexes;
        self.sync_transferred_handles();
        if let Some(console) = context.console {
            self.attach_console_context(console)?;
        }
        Ok(())
    }
    /// Publish primary handles before the parent is suspended. Resources keep
    /// their open description; only the receiving process gets the new alias.
    pub fn publish_handles(&mut self) {
        for (index, thread) in self.threads.iter().enumerate() {
            if !thread.handle_closed {
                self.object_handles
                    .bind(thread.handle, handles::HandleObject::Thread(index + 1));
            }
            if let Some(code) = thread.exit_code {
                self.object_handles.set_exit(Some(index + 1), code);
            }
        }
        if let Some(code) = self.main_thread.exit_code {
            self.object_handles.set_exit(Some(0), code);
        }
        for handle in self.vfs.open_handles() {
            if self.object_handles.is_closed(handle) {
                continue;
            }
            let object = if self.vfs.is_open(handle) {
                handles::HandleObject::File(handle)
            } else {
                handles::HandleObject::Device(handle)
            };
            self.object_handles.bind(handle, object);
            if let Some(mut file) = self.vfs.export_handle(handle) {
                if self.vfs.is_mp3_decoder(handle) {
                    let key = self.vfs.mp3_stream_key(handle);
                    file = file.with_mas(key, self.audio.export_mas_stream(key));
                }
                self.object_handles
                    .export_file(self.object_handles.get(handle).unwrap(), file);
            }
        }
    }

    /// Drop per-stream state on both local and cross-process handle closure.
    pub fn forget_crt_stream(&mut self, handle: u32) {
        self.crt_pushback.remove(&handle);
        self.crt_stream_errors.remove(&handle);
        self.crt_stream_eof.remove(&handle);
    }

    pub fn sync_transferred_handles(&mut self) {
        for (&handle, child) in &mut self.child_processes {
            if let Some(pid) = self.object_handles.child_id(handle) {
                if let Some(code) = self.object_handles.exit_code(pid, None) {
                    child.exit_code = Some(code);
                }
            }
        }

        if self.object_handles.poll_file_changes() {
            for (handle, object) in self.object_handles.take_files() {
                if let Some((key, playback)) = object.mas() {
                    self.audio.import_mas_stream(key, playback);
                }
                self.vfs.import_handle(handle, object);
            }
            for handle in self.vfs.open_handles() {
                if self.object_handles.is_closed(handle) {
                    self.forget_crt_stream(handle);
                    if self.vfs.is_mp3_decoder(handle) {
                        let key = self.vfs.mp3_stream_key(handle);
                        self.vfs.close(handle);
                        if !self
                            .vfs
                            .mp3_decoder_handles()
                            .iter()
                            .any(|&h| self.vfs.mp3_stream_key(h) == key)
                        {
                            self.audio.detach_mas_stream(key);
                        }
                    } else {
                        self.vfs.close(handle);
                    }
                }
            }
        }
        if let Some(code) = self.main_thread.exit_code {
            self.object_handles.set_exit(Some(0), code);
        }
        for (index, thread) in self.threads.iter().enumerate() {
            if let Some(code) = thread.exit_code {
                self.object_handles.set_exit(Some(index + 1), code);
            }
        }
    }
    fn clean_object(&mut self, object: handles::HandleObject, last: bool) {
        if !last {
            return;
        }
        match object {
            handles::HandleObject::Event(key) => {
                self.events.remove(&key);
            }
            handles::HandleObject::Semaphore(key) => {
                self.semaphores.remove(&key);
            }
            handles::HandleObject::Mutex(key) => {
                self.mutexes.remove(&key);
            }
            _ => {}
        }
    }

    /// Attach one device budget to every allocator before guest execution.
    /// A failed attachment leaves the previous profile intact.
    pub fn configure_memory_division(
        &mut self,
        division: Option<memory_division::MemoryDivision>,
    ) -> bool {
        let previous = self.memory_division.clone();
        if !self.heap.attach_ram(division.clone()) {
            return false;
        }
        if (division.is_some() || previous.is_some())
            && !self.registry.attach_ram(division.as_ref())
        {
            self.heap.attach_ram(previous);
            return false;
        }
        self.vfs.attach_ram(division.clone());
        self.memory_division = division;
        true
    }

    /// Record process termination without changing the suspended parent process.
    pub fn record_process_exit(&mut self, code: u32) {
        self.process_exit_code = Some(code);
        self.com
            .retire_threads(&mut self.heap, &mut self.dynamic_exports, |_| true);
        for &p in self.com.streams.objects.keys() {
            self.heap.free(p);
        }
        for b in self.com.streams.backings.values() {
            if b.delete_on_release {
                self.heap.free(b.handle);
            }
        }
        for &p in self.com.bindings.objects.keys() {
            self.heap.free(p);
        }
        for &p in self.com.automation.arrays.keys() {
            self.heap.free(p);
        }
        for &p in self.com.automation.objects.keys() {
            self.heap.free(p);
        }
        for d in self.com.automation.descriptors.values() {
            for &p in &d.allocations {
                self.heap.free(p);
            }
        }
        for &p in &self.com.automation.transient {
            self.heap.free(p);
        }
        self.com = Default::default();
        self.release_console_window();
        self.control_panel = None;
        self.console.callback = None;
        self.timed_send = Default::default();
        self.window_aux.retire_threads(&mut self.heap, |_| true);
        self.controls
            .retire_common_frames(&mut self.heap, |_| false);
        self.controls
            .retire_updown_frames(&mut self.heap, |_| false);
        self.window_aux.properties.clear();
        self.window_aux.carets.threads.clear();
        let owned: Vec<_> = self.window_aux.classic.window_dcs.keys().copied().collect();
        for h in owned {
            self.window_aux.classic.discard(h, &mut self.gdi);
        }
        for (_, p) in self.legacy_winsock.hostent_buffers.drain() {
            self.heap.free(p);
        }
        self.legacy_winsock.startups = 0;
        self.ipv4.clear();
        self.notification_icons.clear();
        self.device_notification_queues.clear();
        self.tls_slots_used = 0;
        self.thread_tls.clear();
        self.dll_notification_frame = None;
        self.object_handles.set_exit(None, code);
        self.object_handles.mark_inactive();
        self.main_thread.exit_code.get_or_insert(code);
        for thread in &mut self.threads {
            if !thread.finished {
                thread.finished = true;
                thread.exit_code = Some(code);
            }
        }
        self.message_frames.clear();
        self.notify_message_frames.clear();
        for frame in self.gdi.font_enum_frames.drain(..) {
            self.heap.free(frame.scratch);
        }
        self.gdi.clear_guest_fonts();
        self.gdi.owner_draw_frames.clear();
        self.gdi.list_paint_frames.clear();
        self.gdi.control_color_frames.clear();
        self.gdi.dialog_backgrounds.clear();
        self.gdi.list_paint_stamps.clear();
        self.gdi.paint_erase_frames.clear();
        self.gdi.pending_window_erases.clear();
        self.gdi.owner_draw_states.clear();
        self.accelerator_frames.clear();
        self.shell_status = None;
        self.local_document = None;
        self.shell_keyboard = shell_keyboard::ShellKeyboard::default();
        self.internet.gprs_connected = false;
        self.sync_transferred_handles();
        let pid = self.object_handles.process_id();
        self.mutexes.retain(|_, mutex| {
            if mutex.owner.is_some_and(|(owner, _)| owner == pid) {
                mutex.owner = None;
                mutex.depth = 0;
                mutex.abandoned = true;
            }
            true
        });
    }

    /// Paint the built-in child controls on top of whatever the guest
    /// last drew, so the frame the host is about to show has them.
    ///
    /// `EndPaint` already repaints the controls, but the guest's
    /// `WM_PAINT` is several dirtying steps long — CERF BlankApp does
    /// `FillRect(white)`, then `BitBlt`s its logo, then `EndPaint` —
    /// and a frontend snapshots on *every* `frame_counter` change. A
    /// snapshot landing between the white fill and `EndPaint` shows a
    /// window with no children, which reads as flicker.
    ///
    /// A device has no such window: the display driver composites the
    /// child windows over the parent's pixels on the way to the panel,
    /// so a half-finished parent repaint can never hide them. This is
    /// that composite step, and it deliberately does *not* call
    /// [`Framebuffer::mark_dirty`] — it runs at the presentation
    /// boundary, and dirtying there would ask for another frame
    /// forever.
    /// Host-owned SIP and popup overlays. Their pixels never enter the guest's
    /// GDI/GAPI framebuffer, so dismissal reveals the unmodified game image.
    pub fn presentation_framebuffer(
        &mut self,
    ) -> Result<std::borrow::Cow<'_, Framebuffer>, String> {
        self.presentation_with_drag(true)
    }
    /// CE's global compositor draws transparent drag pixels over the combined
    /// desktop, rather than baking this process's background into their mask.
    pub fn window_presentation_framebuffer(
        &mut self,
    ) -> Result<std::borrow::Cow<'_, Framebuffer>, String> {
        self.presentation_with_drag(false)
    }
    fn presentation_with_drag(
        &mut self,
        drag: bool,
    ) -> Result<std::borrow::Cow<'_, Framebuffer>, String> {
        if self
            .local_document
            .as_ref()
            .is_some_and(|doc| doc.view.is_some())
        {
            let view = self
                .local_document
                .as_mut()
                .and_then(|doc| doc.view.as_mut())
                .unwrap();
            view.frame.frame_counter = self.framebuffer.frame_counter;
            view.frame
                .set_backlight_level(self.framebuffer.backlight_level());
            return Ok(std::borrow::Cow::Borrowed(&view.frame));
        }
        self.sync_window_bars()?;
        let double_gdi = self.user_pixel_scale() == 2
            && !self.fb_mapped
            && self.framebuffer.directdraw.fullscreen_owner.is_none()
            && !self.framebuffer.has_system_video()
            && self.framebuffer.gpu_source().is_none()
            && self
                .framebuffer
                .resident_cpu()
                .is_some_and(|frame| frame.presentation_rgb565_unadjusted().is_some());
        let menu = self.presentation_menu_handle();
        let window_outline = drag.then(|| self.window_outline_borders()).flatten();
        if !double_gdi
            && (!self.shell_keyboard.sip || !self.shell_keyboard.visible)
            && menu.is_none()
            && self.native_caret().is_none()
            && !self.window_aux.classic.enabled
            && !self.controls.has_list_marquee()
            && window_outline.is_none()
            && !(drag
                && self
                    .gdi
                    .image_drag
                    .as_ref()
                    .is_some_and(|drag| drag.visible))
        {
            return Ok(std::borrow::Cow::Borrowed(
                self.framebuffer.presentation_cpu()?,
            ));
        }
        let mut frame = self.framebuffer.presentation_cpu()?.clone();
        // Native GDI/SIP overlays use guest coordinates and take precedence.
        frame.clear_render_presentation();
        self.refresh_console_window().map_err(|e| e.to_string())?;
        if self.window_aux.classic.enabled {
            self.render_classic_windows(&mut gdi::Surface::Screen(&mut frame))?;
        }
        if !self.window_aux.classic.enabled {
            self.controls
                .render_list_marquee_on_screen(&mut gdi::Surface::Screen(&mut frame));
            self.render_native_caret(&mut gdi::Surface::Screen(&mut frame));
        }
        if let Some(handle) = menu {
            self.gdi.shell_menus.render(
                handle,
                &mut gdi::Surface::Screen(&mut frame),
                &self.gdi,
                &self.menu_items,
                &self.menus,
            );
        }
        self.shell_keyboard
            .render(&mut gdi::Surface::Screen(&mut frame));
        if let Some(borders) = window_outline {
            let mut surface = gdi::Surface::Screen(&mut frame);
            for [l, t, r, b] in borders {
                surface.fill_rect_rop(l, t, r - l, b - t, 0, gdi::rop3::DSTINVERT);
            }
        }
        if let Some((x, y, w, h)) = self.image_drag_rect().filter(|_| drag) {
            let image =
                &self.gdi.image_lists[&self.gdi.image_drag.as_ref().unwrap().list_handle].images[0];
            let clip = [0, 0, frame.width as i32, frame.height as i32];
            image.draw(
                &mut gdi::Surface::Screen(&mut frame),
                x,
                y,
                w as u32,
                h as u32,
                clip,
            );
        }
        if double_gdi {
            frame.double_gdi_pixels();
        }
        Ok(std::borrow::Cow::Owned(frame))
    }

    /// Shared host-overlay policy for CPU presentation and GPU handoff adapters.
    pub fn presentation_menu_handle(&self) -> Option<u32> {
        if self.gdi.shell_menus.tracking.is_some() {
            Some(shell_menu::TRACKING_HANDLE)
        } else {
            self.gdi
                .shell_menus
                .popup_handle()
                .filter(|h| self.shell_bar_foreground(*h))
        }
    }

    /// Walk child parents, never popup owners. The fallback preserves the
    /// caller's policy for legacy unregistered synthetic windows.
    /// The shell bar follows its foreground owner, including owned dialogs.
    pub fn active_shell_bar(&self) -> Option<u32> {
        // A main window created with WS_VISIBLE may never call ShowWindow.
        // Use the visible main window until another window is made active.
        let mut owner = if self.active_window != 0 {
            self.active_window
        } else if self.window_tree_visible(0xdead0001, |_| false) {
            0xdead0001
        } else {
            return None;
        };
        for _ in 0..64 {
            if let Some(h) = self
                .gdi
                .shell_menus
                .bars
                .iter()
                .filter(|(h, b)| {
                    b.owner == owner
                        && !self.shell_bar_covered_by_dialog(**h, b)
                        && (self.window_aux.classic.menu_bars.get(&owner) == Some(*h)
                            || self.window_tree_visible(**h, |_| false))
                })
                .map(|(h, _)| *h)
                .max()
            {
                return Some(h);
            }
            let parent = self.window_parents.get(&owner).copied().unwrap_or(0);
            if parent == 0 || parent == owner {
                break;
            }
            owner = parent;
        }
        None
    }
    pub fn window_tree_visible(&self, hwnd: u32, fallback: impl Fn(u32) -> bool) -> bool {
        let mut current = hwnd;
        let mut visited = std::collections::HashSet::new();
        loop {
            if !visited.insert(current)
                || self
                    .window_destroy_frames
                    .iter()
                    .any(|frame| frame.windows.contains(&current))
            {
                // DestroyWindow removes the window from the display before
                // WM_DESTROY. Its metadata remains valid for native callbacks,
                // but partially dismantled children must never be presented.
                return false;
            }
            let visible = self
                .controls
                .own_visibility(current)
                .or_else(|| self.window_visibility.get(&current).copied())
                .or_else(|| {
                    self.window_styles
                        .get(&current)
                        .map(|s| s.0 & 0x10000000 != 0)
                })
                .unwrap_or_else(|| fallback(current));
            if !visible {
                return false;
            }
            let parent = if let Some(child) = self.controls.get(current) {
                Some(child.parent)
            } else if self
                .window_styles
                .get(&current)
                .is_some_and(|s| s.0 & 0x40000000 != 0)
            {
                self.window_parents.get(&current).copied()
            } else {
                None
            };
            match parent {
                Some(parent) if parent != 0 => current = parent,
                _ => return true,
            }
        }
    }
    pub fn standalone_pocket_pc(&self) -> bool {
        self.gapi_action_key == gapi::VK_RETURN
            && self.ce_version.is_none()
            && !self.window_aux.classic.enabled
            && self.shell_registration.taskbar.is_none()
    }

    /// The standalone Pocket PC taskbar represents the main application.
    /// CE desktop images and classic windows have their own task selection.
    pub fn pocket_pc_main_window(&self, hwnd: u32) -> bool {
        hwnd == 0xdead0001
            && self.standalone_pocket_pc()
            && self.window_procs.contains_key(&hwnd)
            && self.is_taskbar_application_window(hwnd)
    }

    pub fn pocket_pc_minimized(&self) -> bool {
        self.active_window == 0
            && self
                .window_styles
                .get(&0xdead0001)
                .is_some_and(|s| s.0 & 0x2000_0000 != 0)
            && self.pocket_pc_main_window(0xdead0001)
    }

    /// CE images provide their own shell. In PocketPC mode, explicit
    /// SHFullScreen requests control synthetic shell z-order. Otherwise a
    /// visible, borderless native window covering the physical panel occupies
    /// the navigation strip too. Work-area windows and native dialogs retain it.
    pub fn pocket_pc_taskbar_visible(&self) -> bool {
        use shell_menu::TaskbarVisibility;
        // A minimized app no longer owns fullscreen. Preserve its shell
        // preferences so they apply again when it returns to the foreground.
        if self.pocket_pc_minimized() {
            return true;
        }
        if self.ce_version.is_some()
            || self
                .shell_registration
                .taskbar
                .is_some_and(|(h, _)| self.window_visibility.get(&h) != Some(&false))
            || self.gapi_action_key != gapi::VK_RETURN
            || self.gdi.shell_menus.gx_fullscreen
        {
            return false;
        }
        match self.gdi.shell_menus.taskbar_visibility {
            TaskbarVisibility::Shown => return true,
            TaskbarVisibility::Hidden => return false,
            TaskbarVisibility::Automatic => {}
        }
        let hwnd = if self.active_window == 0 {
            0xdead0001
        } else {
            self.active_window
        };
        if self.controls.panel(hwnd).is_some() || self.window_visibility.get(&hwnd) == Some(&false)
        {
            return true;
        }
        let (screen_width, screen_height) = self.user_screen_size();
        let fullscreen = self.window_styles.get(&hwnd).is_some_and(|&(style, _)| {
            // WS_VISIBLE without WS_CHILD or WS_CAPTION. A title alone is not
            // evidence of window chrome; fullscreen engines also set titles.
            style & (0x1000_0000 | 0x4000_0000 | 0x00c0_0000) == 0x1000_0000
        }) && self.window_rects.get(&hwnd).is_some_and(|&(x, y, w, h)| {
            x <= 0
                && y <= 0
                && i64::from(x) + i64::from(w) >= i64::from(screen_width)
                && i64::from(y) + i64::from(h) >= i64::from(screen_height)
        });
        !fullscreen
    }

    /// An imported image always owns its version. A Pocket PC preference
    /// does not switch the loader, registry or native CE services.
    pub fn reported_ce_version(&self) -> (u32, u32, u32) {
        self.ce_version
            .or(self.pocketpc_version)
            .unwrap_or(DEFAULT_POCKET_PC_VERSION)
    }

    // Standalone Pocket PC models VGA and WVGA panels at twice QVGA density.
    fn panel_dpi(&self) -> u16 {
        let (w, h) = (self.framebuffer.width, self.framebuffer.height);
        if self.standalone_pocket_pc() && matches!((w.min(h), w.max(h)), (480, 640 | 800)) {
            192
        } else {
            96
        }
    }

    pub fn user_dpi(&self) -> u16 {
        // Windows Mobile virtualizes only applications targeting subsystem
        // 4.20 or earlier. HI_RES_AWARE opts those older binaries out.
        const NATIVE_DPI_SUBSYSTEM: u32 = (4 << 16) | 21;
        if self.image_metadata.process_version >= NATIVE_DPI_SUBSYSTEM
            || self.image_metadata.high_resolution_aware
        {
            self.panel_dpi()
        } else {
            96
        }
    }

    /// Physical pixels per USER coordinate, independent of GX ownership.
    pub fn user_pixel_scale(&self) -> u16 {
        self.panel_dpi() / self.user_dpi()
    }

    pub fn user_screen_size(&self) -> (u32, u32) {
        let scale = u32::from(self.user_pixel_scale());
        (
            self.framebuffer.width / scale,
            self.framebuffer.height / scale,
        )
    }

    pub fn window_client_size(&self, hwnd: u32) -> Option<(i32, i32)> {
        if let Some(c) = self.controls.get(hwnd) {
            return Some((
                c.w.max(0),
                if c.class == controls::ControlClass::ComboBox {
                    c.choice_window_height()
                } else {
                    c.h
                }
                .max(0),
            ));
        }
        if let Some(p) = self.controls.panel(hwnd) {
            let border = 2 * i32::from(p.border);
            return Some(((p.w - border).max(0), (p.h - border - p.caption_h()).max(0)));
        }
        if self.window_aux.classic.enabled
            && self
                .window_styles
                .get(&hwnd)
                .is_some_and(|s| s.0 & 0x20000000 != 0)
        {
            return Some((0, 0));
        }
        self.window_rects
            .get(&hwnd)
            .map(|r| self.window_metrics(hwnd).client_size(r.2, r.3))
            .or_else(|| {
                // GetDesktopWindow returns the synthetic desktop before a shell
                // has registered a real one. Its client is the entire display.
                (hwnd == 0xdead0001 || hwnd == taskbar::SYNTHETIC_DESKTOP).then(|| {
                    let (w, h) = self.user_screen_size();
                    (w as i32, h as i32)
                })
            })
    }
    pub fn is_shell_desktop_window(&self, hwnd: u32) -> bool {
        self.shell_registration.desktop == Some(hwnd)
            || self
                .window_classes
                .get(&hwnd)
                .is_some_and(|class| windowing::is_shell_desktop_class(class))
    }

    pub fn is_desktop_window(&self, hwnd: u32) -> bool {
        if self.is_shell_desktop_window(hwnd) {
            return true;
        }
        self.window_styles
            .get(&hwnd)
            .zip(self.window_rects.get(&hwnd))
            .is_some_and(|(s, r)| {
                windowing::is_desktop_layer(
                    s.0,
                    *r,
                    (self.framebuffer.width, self.framebuffer.height),
                )
            })
    }
    pub fn window_metrics(&self, hwnd: u32) -> windowing::Metrics {
        if !self.window_aux.classic.enabled
            || self.controls.get(hwnd).is_some()
            || self.controls.panel(hwnd).is_some()
        {
            return windowing::Metrics::default();
        }
        let (style, extended) = self.window_styles.get(&hwnd).copied().unwrap_or_default();
        windowing::Metrics::new(style, extended, self.window_menus.contains_key(&hwnd))
    }
    pub fn embedded_dialog_parent(&self, hwnd: u32) -> Option<u32> {
        (self.window_aux.classic.enabled
            && self.controls.panel(hwnd).is_some()
            && self
                .window_styles
                .get(&hwnd)
                .is_some_and(|s| s.0 & 0x40000000 != 0))
        .then(|| self.window_parents.get(&hwnd).copied())
        .flatten()
        .filter(|&parent| parent != 0 && parent != hwnd)
    }

    pub fn native_window_screen_rect(&self, hwnd: u32) -> Option<(i32, i32, i32, i32)> {
        let (mut rect, parent) = if let Some(panel) = self.controls.panel(hwnd) {
            (
                (panel.x, panel.y, panel.w, panel.h),
                self.embedded_dialog_parent(hwnd),
            )
        } else {
            let rect = *self.window_rects.get(&hwnd)?;
            let child = self
                .window_styles
                .get(&hwnd)
                .is_some_and(|s| s.0 & 0x40000000 != 0);
            let parent = if child {
                Some(*self.window_parents.get(&hwnd)?)
            } else {
                None
            };
            (rect, parent)
        };
        if let Some(parent) = parent {
            let (x, y) = self.window_client_origin(parent)?;
            rect.0 = rect.0.saturating_add(x);
            rect.1 = rect.1.saturating_add(y);
        }
        Some(rect)
    }
    /// Existing clients keep legacy geometry until an embedding selects classic CE.
    pub fn set_classic_windows(&mut self, enabled: bool) {
        self.window_aux.classic.enabled = enabled;
        self.window_aux.classic.last_stamp = None;
        self.window_aux.classic.checked_at = None;
    }
    pub fn native_caret(&self) -> Option<&caret::Caret> {
        if self.modal.is_some() {
            return None;
        }
        let focus = self.controls.focus;
        self.window_aux.carets.threads.values().find(|c| {
            c.hidden == 0 && c.hwnd == focus && self.window_tree_visible(c.hwnd, |_| false)
        })
    }
    pub fn image_drag_rect(&self) -> Option<(i32, i32, i32, i32)> {
        let drag = self.gdi.image_drag.as_ref().filter(|drag| drag.visible)?;
        let image = self
            .gdi
            .image_lists
            .get(&drag.list_handle)?
            .images
            .first()?;
        let origin = if drag.window == 0 {
            (0, 0)
        } else {
            self.window_client_origin(drag.window)?
        };
        Some((
            origin
                .0
                .saturating_add(drag.position.0)
                .saturating_sub(drag.hotspot.0),
            origin
                .1
                .saturating_add(drag.position.1)
                .saturating_sub(drag.hotspot.1),
            image.width as i32,
            image.height as i32,
        ))
    }
    pub fn requires_cpu_presentation_overlay(&self) -> bool {
        self.local_document.is_some()
            || self.shell_keyboard.visible
            || self.presentation_menu_handle().is_some()
            || self.native_caret().is_some()
            || self.window_aux.classic.enabled
            || self
                .gdi
                .image_drag
                .as_ref()
                .is_some_and(|drag| drag.visible)
    }
    pub fn presentation_overlay_stamp(&mut self) -> Result<u64, String> {
        use std::hash::{Hash, Hasher};
        self.sync_window_bars()?;
        let window_outline = self.window_outline_borders();
        let track_windows = self.window_aux.classic.enabled
            || self
                .window_aux
                .desktop_input
                .as_ref()
                .is_some_and(|(_, desktop)| desktop.is_active());
        if self.native_caret().is_none()
            && !track_windows
            && !self.controls.has_list_marquee()
            && window_outline.is_none()
            && self.window_aux.regions.is_empty()
            && self.window_aux.hotkeys.is_empty()
            && !self.captures_all_keys()
        {
            return Ok(0);
        }
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.controls.list_marquee_stamp().hash(&mut h);
        self.window_aux.regions.hash(&mut h);
        self.window_aux.hotkeys.hash(&mut h);
        self.captures_all_keys().hash(&mut h);
        if let Some(borders) = window_outline {
            borders.hash(&mut h);
        }
        if let Some(c) = self.native_caret() {
            (
                c.hwnd,
                c.position,
                c.size,
                c.gray,
                self.window_aux.carets.revision,
                c.shown(std::time::Instant::now(), self.window_aux.carets.blink_ms),
            )
                .hash(&mut h);
        }
        if track_windows {
            if self
                .window_aux
                .classic
                .checked_at
                .is_none_or(|t| t.elapsed() >= std::time::Duration::from_millis(16))
            {
                self.window_aux.classic.last_stamp = Some(self.classic_visual_stamp()?);
                self.window_aux.classic.checked_at = Some(std::time::Instant::now());
            }
            self.window_aux.classic.last_stamp.hash(&mut h);
        }
        Ok(h.finish())
    }
    fn render_native_caret(&self, s: &mut gdi::Surface<'_>) {
        let Some(c) = self
            .native_caret()
            .filter(|c| c.shown(std::time::Instant::now(), self.window_aux.carets.blink_ms))
        else {
            return;
        };
        let Some(origin) = self.window_client_origin(c.hwnd) else {
            return;
        };
        let size = self
            .controls
            .get(c.hwnd)
            .map(|c| (c.w, c.h))
            .or_else(|| {
                self.window_rects
                    .get(&c.hwnd)
                    .map(|r| self.window_metrics(c.hwnd).client_size(r.2, r.3))
            })
            .unwrap_or((0, 0));
        c.render(
            s,
            origin,
            [
                origin.0,
                origin.1,
                origin.0.saturating_add(size.0),
                origin.1.saturating_add(size.1),
            ],
        );
    }
    pub fn window_client_origin(&self, mut hwnd: u32) -> Option<(i32, i32)> {
        let (mut x, mut y) = (0i32, 0i32);
        for _ in 0..64 {
            // Dialog allocation can reuse the legacy canvas handle. A live
            // panel still owns client coordinates (SimCity's Info dialog).
            if let Some(p) = self.controls.panel(hwnd) {
                let (a, b) = p.client_origin();
                x = x.saturating_add(a);
                y = y.saturating_add(b);
                if let Some(parent) = self.embedded_dialog_parent(hwnd) {
                    hwnd = parent;
                    continue;
                }
                return Some((x, y));
            }
            if matches!(hwnd, 0 | 0xdeadde5c)
                || (hwnd == 0xdead0001 && !self.window_rects.contains_key(&hwnd))
            {
                return Some((x, y));
            }
            if let Some(c) = self.controls.get(hwnd) {
                x = x.saturating_add(c.x);
                y = y.saturating_add(c.y);
                hwnd = c.parent;
                continue;
            }
            let r = self.window_rects.get(&hwnd)?;
            let inset = self.window_metrics(hwnd).insets();
            x = x.saturating_add(r.0).saturating_add(inset[0]);
            y = y.saturating_add(r.1).saturating_add(inset[1]);
            if !self
                .window_styles
                .get(&hwnd)
                .is_some_and(|s| s.0 & 0x40000000 != 0)
            {
                return Some((x, y));
            }
            let parent = *self.window_parents.get(&hwnd)?;
            if parent == hwnd {
                return None;
            }
            hwnd = parent;
        }
        None
    }
    pub fn refresh_control_visibility(&mut self) {
        let origins = self
            .window_rects
            .keys()
            .copied()
            .chain(self.controls.panel_handles())
            .filter_map(|h| self.window_client_origin(h).map(|p| (h, p)))
            .collect();
        self.controls.set_native_origins(origins);
        let hidden = self
            .controls
            .window_handles()
            .filter(|&hwnd| {
                !self.window_tree_visible(hwnd, |h| h != 0)
                    || self.directdraw_owns_window_pixels(hwnd)
                    || self.covered_by_foreground_window(hwnd)
            })
            .collect();
        self.controls.set_inherited_hidden(hidden);
    }

    pub fn covered_by_foreground_window(&self, mut hwnd: u32) -> bool {
        let foreground = self.active_window;
        let Some(&(x, y, w, h)) = self.window_rects.get(&foreground) else {
            return false;
        };
        if self.controls.panel(foreground).is_some()
            || !self.window_tree_visible(foreground, |_| false)
        {
            return false;
        }

        // Native top-level window backings are composited before their HLE
        // children. A fully covered window's children must stay behind the
        // foreground window, even when the guest has left them visible.
        for _ in 0..64 {
            if hwnd == foreground {
                return false;
            }
            if let Some(child) = self.controls.get(hwnd) {
                hwnd = child.parent;
            } else if self
                .window_styles
                .get(&hwnd)
                .is_some_and(|style| style.0 & 0x4000_0000 != 0)
            {
                hwnd = self.window_parents.get(&hwnd).copied().unwrap_or(0);
            } else {
                return self.window_rects.get(&hwnd).is_some_and(|&(a, b, c, d)| {
                    x <= a
                        && y <= b
                        && x.saturating_add(w) >= a.saturating_add(c)
                        && y.saturating_add(h) >= b.saturating_add(d)
                });
            }
        }
        false
    }

    fn directdraw_owns_window_pixels(&self, mut hwnd: u32) -> bool {
        let Some((_, owner)) = self.framebuffer.directdraw.fullscreen_owner else {
            return false;
        };
        for _ in 0..64 {
            if hwnd == owner {
                return true;
            }
            if let Some(child) = self.controls.get(hwnd) {
                hwnd = child.parent;
            } else if self
                .window_styles
                .get(&hwnd)
                .is_some_and(|style| style.0 & 0x4000_0000 != 0)
            {
                hwnd = self.window_parents.get(&hwnd).copied().unwrap_or(0);
            } else {
                break;
            }
        }
        false
    }

    pub fn composite_controls(&mut self) {
        if let Err(error) = self.refresh_console_window() {
            log::error!("console presentation: {error}");
        }
        self.composite_window_layers(false);
    }

    /// Present completed native GDI painting even when no HLE controls exist.
    /// Explicit GDI completion triggers this; an unrelated GLES frame must not
    /// replay an old window backing surface over a newly presented game frame.
    pub fn present_window_surfaces(&mut self) {
        self.composite_window_layers(true);
    }

    fn composite_window_layers(&mut self, present_windows: bool) {
        self.refresh_control_visibility();
        // A hidden browser can retain controls and cached native window
        // surfaces after the shell returns to its own renderer. Replay
        // backings on a completed native paint or to compose a visible
        // overlay. Mere retention must not cover a newer video or GLES frame.
        if !present_windows
            && !self.controls.has_visible_content()
            && self.modal.is_none()
            && self.active_shell_bar().is_none()
            && !self.pocket_pc_taskbar_visible()
            && (!self.shell_keyboard.visible || self.shell_keyboard.sip)
        {
            return;
        }
        // Measure before notification stamps/item rectangles, not only before
        // the final render: native list painting must use the same row height.
        self.controls.update_choice_fonts(&self.gdi);
        // Owner-drawn controls belong to the guest. Queue their normal paint
        // notification; the presentation hook must never call guest code itself.
        // A real ListView sends NM_CUSTOMDRAW even when it uses the OS
        // procedure. Schedule a normal WM_PAINT; never run guest code here.
        for c in self.controls.visible_list_views() {
            use std::hash::{Hash, Hasher};
            let proc = self.window_procs.get(&c.parent).copied().unwrap_or(0);
            if proc == 0 {
                continue;
            }
            let mut ancestor = c.parent;
            let mut visible = true;
            for _ in 0..64 {
                if ancestor == 0 {
                    break;
                }
                if self.window_visibility.get(&ancestor) == Some(&false)
                    || self.controls.is_visible(ancestor) == Some(false)
                {
                    visible = false;
                    break;
                }
                let next = self.window_parents.get(&ancestor).copied().unwrap_or(0);
                if next == ancestor {
                    visible = false;
                    break;
                }
                ancestor = next;
            }
            if !visible {
                continue;
            }
            let mut hash = std::collections::hash_map::DefaultHasher::new();
            (
                proc,
                c.x,
                c.y,
                c.w,
                c.h,
                c.style,
                c.font,
                c.list_selected,
                c.list_scroll_y,
                c.list_spacing,
            )
                .hash(&mut hash);
            (
                c.list_background,
                c.list_text_color,
                self.controls.focus == c.hwnd,
            )
                .hash(&mut hash);
            c.list_items.hash(&mut hash);
            c.list_images.hash(&mut hash);
            c.list_image_lists.hash(&mut hash);
            c.list_positions.hash(&mut hash);
            c.list_selection.hash(&mut hash);
            c.list_states.hash(&mut hash);
            let stamp = hash.finish();
            if self.gdi.list_paint_stamps.get(&c.hwnd) != Some(&stamp)
                && self.posted_messages.len() < 256
            {
                self.gdi.list_paint_stamps.insert(c.hwnd, stamp);
                if !self
                    .posted_messages
                    .iter()
                    .any(|m| m.0 == c.hwnd && m.1 == 0xf)
                {
                    self.posted_messages.push_back((c.hwnd, 0xf, 0, 0));
                }
            }
        }
        for c in self.controls.visible_color_controls() {
            use std::hash::{Hash, Hasher};
            let proc = self.window_procs.get(&c.parent).copied().unwrap_or(0);
            if proc == 0 {
                continue;
            }
            let mut ancestor = c.parent;
            let mut visible = true;
            for _ in 0..64 {
                if ancestor == 0 {
                    break;
                }
                if self.window_visibility.get(&ancestor) == Some(&false)
                    || self.controls.is_visible(ancestor) == Some(false)
                {
                    visible = false;
                    break;
                }
                let next = self.window_parents.get(&ancestor).copied().unwrap_or(0);
                if next == ancestor {
                    visible = false;
                    break;
                }
                ancestor = next;
            }
            if !visible {
                continue;
            }
            let mut hash = std::collections::hash_map::DefaultHasher::new();
            (
                proc, c.x, c.y, c.w, c.h, c.style, c.font, c.image, c.enabled, c.checked, c.pressed,
            )
                .hash(&mut hash);
            c.text.hash(&mut hash);
            let stamp = hash.finish();
            if self.gdi.list_paint_stamps.get(&c.hwnd) != Some(&stamp)
                && self.posted_messages.len() < 256
            {
                self.gdi.list_paint_stamps.insert(c.hwnd, stamp);
                if !self
                    .posted_messages
                    .iter()
                    .any(|m| m.0 == c.hwnd && m.1 == 0xf)
                {
                    self.posted_messages.push_back((c.hwnd, 0xf, 0, 0));
                }
            }
        }
        for c in self.controls.owner_draw_controls() {
            let mut ancestor = c.parent;
            let mut visible = true;
            for _ in 0..64 {
                if ancestor == 0 {
                    break;
                }
                if self.window_visibility.get(&ancestor) == Some(&false)
                    || self.controls.is_visible(ancestor) == Some(false)
                {
                    visible = false;
                    break;
                }
                let parent = self.window_parents.get(&ancestor).copied().unwrap_or(0);
                if parent == ancestor {
                    visible = false;
                    break;
                }
                ancestor = parent;
            }
            if !visible {
                continue;
            }
            let state = (
                c.pressed,
                c.enabled,
                self.controls.focus == c.hwnd,
                c.w,
                c.h,
            );
            if self.gdi.owner_draw_states.get(&c.hwnd) != Some(&state)
                && self.posted_messages.len() < 256
            {
                self.gdi.owner_draw_states.insert(c.hwnd, state);
                if !self
                    .posted_messages
                    .iter()
                    .any(|m| m.0 == c.hwnd && m.1 == 0xf)
                {
                    self.posted_messages.push_back((c.hwnd, 0xf, 0, 0));
                }
            }
        }
        self.controls
            .layout_choice_popups(self.framebuffer.height as i32);
        if self.window_aux.classic.enabled {
            if present_windows {
                let mut changed = false;
                for (&hwnd, &dc) in self
                    .window_dcs
                    .iter()
                    .chain(self.window_aux.classic.window_dcs.iter())
                {
                    if !self.window_tree_visible(hwnd, |_| false) {
                        continue;
                    }
                    if let Some(b) = self
                        .gdi
                        .dc(dc)
                        .and_then(|d| d.selected_bitmap)
                        .and_then(|b| self.gdi.bitmap_mut(b))
                    {
                        changed |= b.paint_generation != b.published_generation;
                        b.published_generation = b.paint_generation;
                    }
                }
                if changed {
                    self.framebuffer.mark_dirty();
                }
            }
            return;
        }
        let frame_counter = self.framebuffer.frame_counter;
        let controls = self.controls.clone();
        let modal = self.modal.clone();
        let shell_bar = self.active_shell_bar();
        // No synthetic application title strip precedes the first native
        // window. Layout queries still reserve the normal work area at startup.
        let taskbar = self.pocket_pc_taskbar_visible()
            && (!self.window_rects.is_empty() || self.controls.has_visible_content());
        let title_owner = if self.active_window == 0 {
            0xdead0001
        } else {
            self.active_window
        };
        let taskbar_title = self
            .window_titles
            .get(&title_owner)
            .map(String::as_str)
            .unwrap_or("");
        let navigation_dialog = controls
            .panel(self.active_window)
            .filter(|panel| panel.visible && panel.uses_navigation_bar());
        let mut layers = Vec::new();
        let mut native_paint_changed = false;
        for (&hwnd, &dc) in &self.window_dcs {
            // The fullscreen primary surface owns this window's pixels.
            // Other windows can still composite their GDI content.
            if self.directdraw_owns_window_pixels(hwnd) {
                continue;
            }
            if !present_windows
                && controls.direct_surface_hwnd != 0
                && hwnd == controls.direct_surface_hwnd
            {
                continue;
            }
            let Some(meta) = self.gdi.dc(dc) else {
                continue;
            };
            let Some(bitmap) = meta.selected_bitmap.and_then(|h| self.gdi.bitmap(h)) else {
                continue;
            };
            let (mut current, mut x, mut y, mut owner, mut visible) =
                (hwnd, 0i32, 0i32, 0u32, true);
            for _ in 0..64 {
                if self.window_visibility.get(&current) == Some(&false) {
                    visible = false;
                    break;
                }
                // Match window_client_origin: a real panel takes precedence
                // over the implicit canvas alias and owns its backing layer.
                if let Some(panel) = controls.panel(current) {
                    visible &= panel.visible;
                    let (ox, oy) = panel.client_origin();
                    x = x.saturating_add(ox);
                    y = y.saturating_add(oy);
                    owner = current;
                    break;
                }
                if current == 0
                    || current == 0xdead0000
                    || (current == 0xdead0001 && !self.window_rects.contains_key(&current))
                {
                    break;
                }
                let child = controls.get(current);
                if child.is_some_and(|c| !c.visible) {
                    visible = false;
                    break;
                }
                if let Some(rect) = self.window_rects.get(&current) {
                    x = x.saturating_add(rect.0);
                    y = y.saturating_add(rect.1);
                } else if let Some(child) = child {
                    x = x.saturating_add(child.x);
                    y = y.saturating_add(child.y);
                }
                // Dialog-template controls live in Controls; unlike windows
                // created through CreateWindowEx, they may have no entry in
                // window_parents. Their backing pixels still use client coords.
                let Some(parent) = self
                    .window_parents
                    .get(&current)
                    .copied()
                    .or_else(|| child.map(|c| c.parent))
                else {
                    break;
                };
                if parent == current {
                    visible = false;
                    break;
                }
                current = parent;
            }
            if visible {
                native_paint_changed |= bitmap.paint_generation != bitmap.published_generation;
                let clip = controls
                    .get(hwnd)
                    .map(|c| {
                        (
                            c.w.max(0) as u32,
                            (if c.class == controls::ControlClass::ComboBox {
                                c.choice_closed_height()
                            } else {
                                c.h.max(0)
                            }) as u32,
                        )
                    })
                    .or_else(|| {
                        // A native child may keep a larger backing bitmap after a
                        // resize. Never replay pixels outside its current window.
                        controls
                            .panel(hwnd)
                            .is_none()
                            .then(|| self.window_rects.get(&hwnd))
                            .flatten()
                            .map(|r| (r.2.max(0) as u32, r.3.max(0) as u32))
                    });
                layers.push((hwnd, owner, x, y, bitmap.clone(), clip));
            }
        }
        // EndPaint validates the paint transaction; it is not a request to
        // replay an unchanged cached background over an EGL/DirectDraw frame.
        if present_windows && !native_paint_changed {
            return;
        }
        if !present_windows
            && layers.is_empty()
            && !controls.has_visible_content()
            && modal.is_none()
            && shell_bar.is_none()
            && !taskbar
            && !(self.shell_keyboard.visible && !self.shell_keyboard.sip)
        {
            return;
        }
        // A completed but unchanged paint is not a framebuffer write. Acquire
        // CPU pixels only after that decision, or merely polling EndPaint
        // would materialize and invalidate an otherwise valid shared GPU image.
        let layered_bar = shell_bar.filter(|&h| self.shell_bar_control_layer(h).is_some());
        let frame = match self.framebuffer.cpu_mut() {
            Ok(frame) => frame,
            Err(error) => {
                log::error!("CPU compositor could not access GPU pixels: {error}");
                return;
            }
        };
        let mut surf = gdi::Surface::Screen(frame);
        // Keep each root and its child backings together in USER z-order.
        // HWND allocation order cannot track later activation or placement.
        let stack = &self.window_aux.classic.z_order;
        layers.sort_by_cached_key(|layer| {
            let mut root = layer.0;
            for _ in 0..64 {
                if !self
                    .window_styles
                    .get(&root)
                    .is_some_and(|(style, _)| style & 0x4000_0000 != 0)
                {
                    break;
                }
                let Some(&parent) = self.window_parents.get(&root) else {
                    break;
                };
                root = parent;
            }
            let topmost = self.window_styles.get(&root).is_some_and(|s| s.1 & 8 != 0);
            let position = stack
                .iter()
                .position(|&hwnd| hwnd == root)
                .map_or((false, root as usize), |index| (true, index));
            (topmost, position, layer.0)
        });
        controls.render_composited_with_images(&mut surf, &self.gdi, |owner, surface| {
            for (hwnd, parent, x, y, bm, clip) in &layers {
                if *hwnd == owner
                    || (*parent == owner
                        && controls.get(*hwnd).is_none()
                        && controls.panel(*hwnd).is_none())
                {
                    let (w, h) = clip.unwrap_or((bm.width, bm.height));
                    surface.blit_window_clipped(*x, *y, bm, w, h);
                }
            }
            if layered_bar == Some(owner) {
                self.gdi
                    .shell_menus
                    .render_bar(owner, surface, &self.gdi, &self.menu_items);
            }
        });
        if let Some(handle) = shell_bar.filter(|h| Some(*h) != layered_bar) {
            self.gdi
                .shell_menus
                .render_bar(handle, &mut surf, &self.gdi, &self.menu_items);
        }
        if taskbar {
            self.gdi
                .shell_menus
                .render_taskbar(&mut surf, taskbar_title, navigation_dialog);
        }
        if !self.shell_keyboard.sip {
            self.shell_keyboard.render(&mut surf);
        }
        // The modal goes last: it is a separate top-level window and
        // has to cover whatever the application and its children drew.
        if let Some(modal) = modal {
            modal.render(&mut surf);
        }
        // Polling/compositing overlays must not manufacture another guest frame.
        // Explicit native GDI completion, however, presents window backing pixels
        // that were painted off-screen and never advanced the screen's counter.
        self.framebuffer.frame_counter = frame_counter;
        if present_windows && native_paint_changed {
            for (hwnd, ..) in &layers {
                let bitmap = self
                    .window_dcs
                    .get(hwnd)
                    .and_then(|dc| self.gdi.dc(*dc))
                    .and_then(|dc| dc.selected_bitmap);
                if let Some(bitmap) = bitmap.and_then(|handle| self.gdi.bitmap_mut(handle)) {
                    bitmap.published_generation = bitmap.paint_generation;
                }
            }
            self.framebuffer.mark_dirty();
        }
    }

    /// Look up an already-loaded runtime module by its `HMODULE`.
    pub fn module_by_handle(&self, handle: u32) -> Option<&LoadedModule> {
        self.modules.iter().find(|m| m.handle == handle)
    }

    /// Look up an executable module. CE image requests with an explicit
    /// path also match its guest namespace identity.
    pub fn module_by_name(&self, request: &str) -> Option<&LoadedModule> {
        self.find_loaded_module(request, false)
    }

    /// Passive PE resources may reuse an executable mapping of the same file.
    pub fn module_by_name_including_datafiles(&self, request: &str) -> Option<&LoadedModule> {
        self.find_loaded_module(request, true)
    }

    fn find_loaded_module(&self, request: &str, include_datafiles: bool) -> Option<&LoadedModule> {
        let name = module_file_name(request);
        let path = (self.ce_version.is_some() && request.contains(['\\', '/']))
            .then(|| self.vfs.guest_path_key(&module_request_path(request)));
        self.modules.iter().find(|module| {
            (include_datafiles || !self.image_metadata.datafiles.contains(&module.handle))
                && path.as_ref().map_or_else(
                    || module.name == name,
                    |path| self.vfs.guest_path_key(&module.guest_path) == *path,
                )
        })
    }

    /// Resources and image base to search for a given `hModule`.
    ///
    /// A null / process instance handle means "the EXE", which is also
    /// what we fall back to for a handle we don't recognise: games are
    /// sloppy about what they pass here and the main image is the only
    /// sane default.
    pub fn resource_scope(&self, hmodule: u32) -> (&[ResourceEntry], u32) {
        if hmodule != 0 {
            if let Some(m) = self.module_by_handle(hmodule) {
                return (&m.resources, m.base);
            }
        }
        (&self.resources, self.image_base)
    }

    /// Every resource scope in the process, main image first.
    ///
    /// Used by the handlers that only get a resource *address* (or that
    /// were handed a bogus `hModule`) and have to search everywhere.
    pub fn resource_scopes(&self) -> impl Iterator<Item = (&[ResourceEntry], u32)> {
        std::iter::once((self.resources.as_slice(), self.image_base)).chain(
            self.modules
                .iter()
                .map(|m| (m.resources.as_slice(), m.base)),
        )
    }

    /// Find the file backing a guest module request. CE image profiles use
    /// the device namespace; standalone games retain their host search roots.
    pub fn find_module_file(&self, request: &str) -> Option<PathBuf> {
        if self.ce_version.is_some() {
            return self.find_ce_module_file(request, None);
        }
        if request.contains(['\\', '/']) {
            if self.vfs.has_filesystem_mount_for(request) {
                return self.vfs.resolve_mounted_file(&module_request_path(request));
            }
            if let Some(path) = self.vfs.resolve(request).filter(|path| path.is_file()) {
                return Some(path);
            }
        } else if let Some(directory) = module_directory(&self.module_path) {
            let path = format!(r"{directory}\{}", module_request_path(request));
            if self.vfs.has_filesystem_mount_for(&path) {
                // A mounted device application resolves its imports in the
                // guest filesystem, with its own directory ahead of Windows.
                return self.vfs.resolve_mounted_file(&path).or_else(|| {
                    let windows = format!(r"\Windows\{}", module_request_path(request));
                    self.vfs.resolve_mounted_file(&windows)
                });
            }
        }
        let name = module_file_name(request);
        self.module_search_dirs
            .iter()
            .find_map(|dir| host_module_file(dir, &name))
    }

    /// The importing module's directory has precedence for its dependencies.
    /// Both that directory and the application path are guest paths.
    pub fn find_module_dependency(
        &self,
        request: &str,
        importer_host: &Path,
        importer_guest: &str,
    ) -> Option<PathBuf> {
        if self.ce_version.is_some() {
            return self.find_ce_module_file(request, module_directory(importer_guest));
        }
        if request.contains(['\\', '/']) && self.vfs.has_filesystem_mount_for(request) {
            return self.find_module_file(request);
        }
        if let Some(directory) = module_directory(importer_guest) {
            let path = format!(r"{directory}\{}", module_request_path(request));
            if self.vfs.has_filesystem_mount_for(&path) {
                return self
                    .vfs
                    .resolve_mounted_file(&path)
                    .or_else(|| self.find_module_file(request));
            }
        }
        importer_host
            .parent()
            .and_then(|dir| host_module_file(dir, &module_file_name(request)))
            .or_else(|| self.find_module_file(request))
    }

    fn find_ce_module_file(&self, request: &str, importer_dir: Option<&str>) -> Option<PathBuf> {
        let request = module_request_path(request);
        if request.contains(['\\', '/']) {
            return self.vfs.resolve_mounted_file(&request);
        }
        importer_dir
            .into_iter()
            .chain(std::iter::once(
                module_directory(&self.module_path).unwrap_or_else(|| self.vfs.default_dir()),
            ))
            .chain([r"\Windows", r"\"])
            .find_map(|dir| {
                let dir = dir.trim_end_matches(['\\', '/']);
                self.vfs.resolve_mounted_file(&format!(r"{dir}\{request}"))
            })
    }
}

fn module_directory(path: &str) -> Option<&str> {
    path.rsplit_once(['\\', '/']).map(|(dir, _)| dir)
}

fn module_request_path(request: &str) -> std::borrow::Cow<'_, str> {
    let name = request.rsplit(['\\', '/']).next().unwrap_or(request);
    if name.contains('.') {
        request.into()
    } else {
        format!("{request}.dll").into()
    }
}

fn host_module_file(dir: &Path, name: &str) -> Option<PathBuf> {
    let direct = dir.join(name);
    if direct.is_file() {
        return Some(direct);
    }
    std::fs::read_dir(dir).ok()?.flatten().find_map(|entry| {
        let path = entry.path();
        (entry
            .file_name()
            .to_string_lossy()
            .eq_ignore_ascii_case(name)
            && path.is_file())
        .then_some(path)
    })
}

/// Normalise a guest module request to a lower-cased bare file name with
/// a `.dll` extension (`"\\Windows\\PegCards"` -> `"pegcards.dll"`).
pub fn module_file_name(request: &str) -> String {
    let base = request
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(request)
        .to_ascii_lowercase();
    if base.contains('.') {
        base
    } else {
        format!("{base}.dll")
    }
}

/// Saved register context for one cooperative guest thread.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct GuestThread {
    /// Owned mapping (base, bytes, inside the pre-mapped heap arena).
    pub stack_region: Option<(u32, u32, bool)>,
    pub dll_thread_attach_delivered: bool,
    pub dll_thread_detach_delivered: bool,
    pub entry: u32,
    pub parameter: u32,
    pub stack_top: u32,
    pub stack_size: u32,
    pub exit_va: u32,
    pub resume_pc: u32,
    pub handle: u32,
    /// Synthetic `GetCurrentThreadId` value. `PostThreadMessageW`
    /// targets a thread by this id, so it has to be stable and
    /// non-zero for the whole life of the thread.
    pub id: u32,
    /// Messages posted to *this thread* rather than to a window.
    /// `GetMessageW` running on the thread drains this queue; the
    /// window queue (`KernelState::posted_messages`) belongs to the
    /// main thread only.
    pub messages: std::collections::VecDeque<(u32, u32, u32)>,
    pub saved_regs: [u32; 17],
    pub worker_regs: [u32; 17],
    pub worker_saved: bool,
    pub started: bool,
    pub suspend_count: u32,
    /// Monotonic millisecond deadline set by worker Sleep; zero is ready.
    pub sleep_until_ms: u64,
    pub finished: bool,
    /// Termination status, retained after the thread stops.
    pub exit_code: Option<u32>,
    /// Closing a handle does not terminate its thread.
    pub handle_closed: bool,
    /// Set while the thread is parked on a *re-entering* blocking call
    /// (`park_worker_and_reevaluate`): the
    /// parked state will re-run the same API call. It is eligible only
    /// when its message queue/object is ready or its finite wait deadline
    /// has expired — see `resume_worker_reenter`.
    pub parked_in_pump: bool,
    /// Waitable handles associated with a re-entering WaitFor* call.
    /// Empty means a message-pump wait (`GetMessageW`). Keeping the
    /// dependency here lets the cooperative scheduler distinguish a
    /// genuinely wakeable waiter from one whose objects are still idle.
    pub parked_wait_handles: Vec<u32>,
    /// `true` for WaitForMultipleObjects(..., TRUE, ...).
    pub parked_wait_all: bool,
}
#[allow(clippy::too_many_arguments)]
impl GuestThread {
    pub fn new(
        entry: u32,
        parameter: u32,
        stack_top: u32,
        stack_size: u32,
        exit_va: u32,
        resume_pc: u32,
        handle: u32,
        saved_regs: [u32; 17],
    ) -> Self {
        Self {
            stack_region: None,
            dll_thread_attach_delivered: false,
            dll_thread_detach_delivered: false,
            entry,
            parameter,
            stack_top,
            stack_size,
            exit_va,
            resume_pc,
            handle,
            id: 0,
            messages: std::collections::VecDeque::new(),
            saved_regs,
            worker_regs: [0; 17],
            worker_saved: false,
            started: false,
            suspend_count: 0,
            sleep_until_ms: 0,
            finished: false,
            exit_code: None,
            handle_closed: false,
            parked_in_pump: false,
            parked_wait_handles: Vec::new(),
            parked_wait_all: false,
        }
    }
}

/// State of one in-flight `qsort` call.
///
/// The C library sorts in place with `int (*compar)(const void *, const
/// void *)`, and that comparison function is guest code, so the sort
/// cannot simply run inside the Rust handler. Instead the handler
/// performs a *binary* insertion sort and suspends at every comparison:
/// it points R0/R1 at the two elements, sets LR back to its own thunk
/// and `JumpTo`s the comparator. Binary insertion sort is the right
/// shape for that trade-off — it needs only `O(n log n)` comparisons
/// (each one an expensive guest round-trip) while the `O(n^2)` element
/// moves are plain host-side `memmove`s.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct QsortFrame {
    /// `base` — start of the array, from R0 on the first call.
    pub base: u32,
    /// `num` — element count, from R1.
    pub num: u32,
    /// `width` — `sizeof(element)`, from R2.
    pub width: u32,
    /// `compar` — guest comparison function, from R3.
    pub compar: u32,
    /// Index of the element currently being inserted (`1..num`).
    pub i: u32,
    /// Low bound of the binary search for element `i`'s new home.
    pub lo: u32,
    /// High bound of that binary search.
    pub hi: u32,
    /// Midpoint whose comparison result we are waiting for.
    pub mid: u32,
    /// LR on entry — where `qsort` returns once the array is sorted.
    pub saved_lr: u32,
}

/// One in-flight iteration of the MSVC C++ EH vector iterators
/// (`??_L@YAXPAXIHP6AX0@Z1@Z` / `??_M@YAXPAXIHP6AX0@Z@Z`).
///
/// Field naming mirrors the documented MSVC prototype:
/// ```text
///   void __cdecl `vector constructor iterator'(
///       void *  pBegin,
///       UINT    cbElement,
///       int     nElements,
///       void   (__cdecl *pCtor)(void *),
///       void   (__cdecl *pCleanupCtor)(void *));
///
///   void __cdecl `vector destructor iterator'(
///       void *  pBegin,
///       UINT    cbElement,
///       int     nElements,
///       void   (__cdecl *pDtor)(void *));
/// ```
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct VectorIterFrame {
    /// Pointer to element 0 (`??_L`) / element N-1 (`??_M`) of the
    /// array, captured from R0 on the very first call.
    pub p_begin: u32,
    /// `sizeof(T)` from R1.
    pub cb_element: u32,
    /// `N` from R2.
    pub n_elements: i32,
    /// Per-element callback pointer from R3 (ctor for `??_L`, dtor
    /// for `??_M`).
    pub p_func: u32,
    /// Cleanup ctor function pointer from `[sp+0]`. Used only by
    /// `??_L` to unwind partially-constructed arrays — `??_M` always
    /// stores `0` here.
    pub p_cleanup: u32,
    /// `true` for `??_M` (destructor iterator), which walks the
    /// array in reverse order.
    pub is_dtor: bool,
    /// Index of the next element to construct / destruct.
    pub i: i32,
    /// LR on entry, i.e. the address the iterator should return to
    /// once every element has been processed. Restored into LR on
    /// the final iteration's `ReturnedR0`.
    pub saved_lr: u32,
    /// Thunk this iteration is running on. `??_L` and `??_M` are
    /// separate imports with separate thunks, and both can be live
    /// at once.
    pub thunk_va: u32,
    /// Guest SP when the iterator was called. The per-element
    /// callback is entered with this exact SP and restores it before
    /// branching back to the thunk, so a re-entry whose SP still
    /// matches is that callback returning, while a lower SP means
    /// the callback has started a nested array of its own.
    pub sp_at_call: u32,
}

/// One IAT entry that has been resolved to a host-side stub.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Thunk {
    pub thunk_va: u32,
    pub iat_va: u32,
    pub dll: String,
    pub binding: ImportBinding,
    /// Optional human-readable name used in logs (e.g. resolved from
    /// an ordinal map).
    pub friendly_name: Option<String>,
}

impl Thunk {
    pub fn label(&self) -> String {
        match (&self.binding, &self.friendly_name) {
            (_, Some(n)) => format!("{}!{}", self.dll, n),
            (ImportBinding::Name(n), _) => format!("{}!{}", self.dll, n),
            (ImportBinding::Ordinal(o), _) => format!("{}!#{}", self.dll, o),
        }
    }
}

/// Very small chunk-based heap allocator that hands out chunks from a
/// fixed guest VA range. Implemented as a free list of free blocks
/// keyed by start VA, with coalescing on free.
///
/// The expected use case is *games* that do a couple thousand small
/// allocations — fragmentation behaviour is fine for that. We do not
/// try to compete with `dlmalloc`. Each allocated block is preceded
/// by an 8-byte header so `free()` can recover the size and link the
/// block back into the free list.
/// CE private allocations grow above the executable, in the active 32-MiB
/// slot. Leave room for the existing writable stack guard and honor PE's
/// reservation. Higher-based/non-CE images retain the previous flat layout.
fn private_process_layout(image: &LoadedImage) -> Option<(u32, u32, u32)> {
    if image.subsystem != pocket_pe::subsystem::WINDOWS_CE_GUI || image.image_base < 0x10000 {
        return None;
    }
    let mut end = image.image_base.checked_add(image.size_of_image)?;
    for section in &image.sections {
        let section_end = image
            .image_base
            .checked_add(section.virtual_address)?
            .checked_add(section.virtual_size.max(section.data.len() as u32))?;
        end = end.max(section_end);
    }
    let stack_base = end.checked_add(0x2000)?.checked_add(0xffff)? & !0xffff;
    let reserve = if image.stack_reserve == 0 {
        DEFAULT_STACK_SIZE
    } else {
        image.stack_reserve
    };
    let stack_size = reserve.max(0x10000).checked_add(0xffff)? & !0xffff;
    let heap_base = stack_base.checked_add(stack_size)?;
    (heap_base <= 0x01ff_0000).then_some((stack_base, stack_size, heap_base))
}

mod heap_snapshot;
mod private_heaps;
pub use heap_snapshot::HeapSnapshot;

#[derive(Debug)]
pub struct Heap {
    base: u32,
    size: u32,
    regions: Vec<(u32, u32)>,
    /// Sorted by start VA. Each entry is `(start, size)` of free space.
    free: Vec<(u32, u32)>,
    // Adding an arena can leave adjacent free entries until the next free.
    free_may_touch: bool,
    /// Out-of-band tracker of `(user_ptr -> requested_size)` for every
    /// outstanding allocation. We keep it host-side so the guest can
    /// not accidentally corrupt the bookkeeping by writing past its
    /// own buffer (Pocket PC games do this all the time). It also lets
    /// `Heap::msize(p)` answer in O(1).
    live: HashMap<u32, LiveAllocation>,
    private: private_heaps::PrivateHeaps,
    ram: Option<memory_division::MemoryDivision>,
    image_memory: std::sync::Arc<image_memory::ImageMemory>,
    page_refs: HashMap<u32, u32>,
    resident: Vec<(u32, u32)>,
    virtual_blocks: HashMap<u32, VirtualBlock>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct VirtualBlock {
    size: u32,
    committed: std::collections::HashSet<u32>,
    // For independent VA reservations, virtual page -> charged arena page.
    // These are accounting tokens; their arena addresses are never exposed.
    backing: Option<HashMap<u32, u32>>,
    allocation_protect: u32,
    protection: HashMap<u32, u32>,
}

impl Drop for Heap {
    fn drop(&mut self) {
        if let Some(ram) = &self.ram {
            ram.release_program(self.page_refs.len() as u32);
        }
    }
}

const HEAP_HEADER_BYTES: u32 = 8;
const HEAP_ALIGN: u32 = 8;
// HLE shared allocation VA, above the original heap and below the legacy
// stack. File views start at 0x60000000; runtime modules end at 0x50000000.
// This is address space, not additional emulated physical RAM.
const HOST_VIRTUAL_BASE: u32 = 0x5400_0000;
const HOST_VIRTUAL_END: u32 = 0x5f00_0000;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct LiveAllocation {
    size: u32,
    cpp: bool,
}

impl Heap {
    pub fn new(base: u32, size: u32) -> Self {
        Self {
            base,
            size,
            regions: vec![(base, size)],
            free: vec![(base, size)],
            free_may_touch: false,
            private: Default::default(),
            live: HashMap::new(),
            ram: None,
            image_memory: std::sync::Arc::new(image_memory::ImageMemory::default()),
            page_refs: HashMap::new(),
            resident: Vec::new(),
            virtual_blocks: HashMap::new(),
        }
    }

    /// Add an independently mapped allocation arena, after existing regions.
    pub fn add_region(&mut self, base: u32, size: u32) {
        assert!(size > 0 && base.checked_add(size).is_some());
        assert!(self
            .regions
            .iter()
            .all(|&(start, len)| base >= start + len || base + size <= start));
        self.regions.push((base, size));
        let at = self.free.partition_point(|&(start, _)| start < base);
        self.free.insert(at, (base, size));
        self.free_may_touch = true;
    }

    /// Reserve page-aligned stack storage from the top of the private slot.
    /// It is excluded from normal allocations and remains resident for the
    /// lifetime of the thread, then returned to the allocation arena.
    pub fn reserve_stack(&mut self, size: u32) -> Option<u32> {
        for index in (0..self.free.len()).rev() {
            let (start, len) = self.free[index];
            let end = start.checked_add(len)? & !0xfff;
            if end > 0x0200_0000 {
                continue;
            }
            let Some(base) = end.checked_sub(size) else {
                continue;
            };
            if base < start {
                continue;
            }
            if !self.retain_pages(base, size) {
                return None;
            }
            self.resident.push((base, size));
            self.free[index].1 = base - start;
            if self.free[index].1 == 0 {
                self.free.remove(index);
            }
            return Some(base);
        }
        None
    }

    /// Claim page-aligned storage at its fixed address in an existing arena.
    /// ROM DLL globals share the process slot with heaps and thread stacks;
    /// claiming only wholly free bytes prevents either owner from reusing them.
    /// The arena's CPU mapping remains in place. Return this lease through
    /// `release_arena_region`, shared with thread stack teardown.
    pub fn reserve_arena_region(&mut self, base: u32, size: u32) -> bool {
        if base & 0xfff != 0 || size == 0 || size & 0xfff != 0 {
            return false;
        }
        let Some(end) = base.checked_add(size) else {
            return false;
        };
        let Some(index) = self.free.iter().position(|&(start, len)| {
            base >= start && start.checked_add(len).is_some_and(|limit| end <= limit)
        }) else {
            return false;
        };
        if !self.retain_resident(base, size) {
            return false;
        }
        let (start, len) = self.free.remove(index);
        if base > start {
            self.free.push((start, base - start));
        }
        if end < start + len {
            self.free.push((end, start + len - end));
        }
        self.free.sort_unstable_by_key(|region| region.0);
        true
    }

    /// Return a private stack reservation to the normal allocation arena.
    pub fn release_stack(&mut self, base: u32, size: u32) {
        self.release_arena_region(base, size);
    }

    /// Release storage leased from an arena without destroying its CPU mapping.
    pub fn release_arena_region(&mut self, base: u32, size: u32) {
        if !self.resident.contains(&(base, size)) {
            return;
        }
        self.release_resident(base, size);
        self.free.push((base, size));
        self.free.sort_unstable_by_key(|r| r.0);
        let mut merged: Vec<(u32, u32)> = Vec::new();
        for (start, len) in self.free.drain(..) {
            if let Some(last) = merged.last_mut() {
                if last.0 + last.1 == start {
                    last.1 += len;
                    continue;
                }
            }
            merged.push((start, len));
        }
        self.free = merged;
    }
    pub fn base(&self) -> u32 {
        self.base
    }
    pub fn contains_range(&self, address: u32, size: u32) -> bool {
        self.regions.iter().any(|&(base, len)| {
            address >= base
                && address
                    .checked_add(size)
                    .is_some_and(|end| end <= base + len)
        })
    }

    pub fn size(&self) -> u32 {
        self.size
    }

    /// Return the user pointer (after the 8-byte header), or `None`
    /// if the heap has no large-enough free block.
    pub fn alloc(&mut self, requested: u32) -> Option<u32> {
        self.alloc_with_origin(requested, false)
    }

    pub fn alloc_cpp(&mut self, requested: u32) -> Option<u32> {
        self.alloc_with_origin(requested, true)
    }

    fn alloc_with_origin(&mut self, requested: u32, cpp: bool) -> Option<u32> {
        let p = self.reserve_chunk(requested)?;
        self.live.insert(
            p,
            LiveAllocation {
                size: requested,
                cpp,
            },
        );
        Some(p)
    }

    fn chunk_size(requested: u32) -> Option<u32> {
        let aligned = requested.max(1).checked_add(HEAP_ALIGN - 1)? & !(HEAP_ALIGN - 1);
        aligned.checked_add(HEAP_HEADER_BYTES)
    }

    fn reserve_chunk(&mut self, requested: u32) -> Option<u32> {
        let need = Self::chunk_size(requested)?;
        for i in 0..self.free.len() {
            let (start, sz) = self.free[i];
            if sz >= need {
                if !self.retain_pages(start, need) {
                    continue;
                }
                if sz == need {
                    self.free.remove(i);
                } else {
                    self.free[i] = (start + need, sz - need);
                }
                return Some(start + HEAP_HEADER_BYTES);
            }
        }
        None
    }

    /// A clipboard/global-memory transfer must not adopt C++ object storage.
    pub fn owns_global_block(&self, user_ptr: u32) -> bool {
        self.live
            .get(&user_ptr)
            .is_some_and(|allocation| !allocation.cpp)
    }

    /// Requested size of a still-live guest allocation.
    pub fn msize(&self, user_ptr: u32) -> Option<u32> {
        self.live.get(&user_ptr).map(|allocation| allocation.size)
    }

    /// Free a previously allocated chunk. The size is recovered from
    /// our live-block table; if the caller passes a bogus pointer we
    /// log and ignore.
    pub fn free(&mut self, user_ptr: u32) {
        self.free_with_origin(user_ptr, true);
    }

    /// C free must not reclaim an object owned by C++ operator delete.
    pub fn free_crt(&mut self, user_ptr: u32) {
        self.free_with_origin(user_ptr, false);
    }

    fn free_with_origin(&mut self, user_ptr: u32, allow_cpp: bool) {
        if user_ptr == 0 {
            return;
        }
        let std::collections::hash_map::Entry::Occupied(entry) = self.live.entry(user_ptr) else {
            log::warn!("heap.free: unknown pointer 0x{user_ptr:08x} (double free?)");
            return;
        };
        if !allow_cpp && entry.get().cpp {
            log::debug!("free ignored for C++ allocation 0x{user_ptr:08x}");
            return;
        }
        let allocation = entry.remove();
        self.release_chunk(user_ptr, allocation.size);
    }

    // Only the two host-side live tables supply these extents. A chunk may
    // span adjacent, coalesced regions or belong to a lower overflow arena.
    fn release_chunk(&mut self, user_ptr: u32, size: u32) {
        let block_start = user_ptr - HEAP_HEADER_BYTES;
        let block_size = Self::chunk_size(size).expect("validated live allocation");
        self.release_pages(block_start, block_size);
        self.return_extent(block_start, block_size);
    }

    fn return_extent(&mut self, block_start: u32, block_size: u32) {
        let mut pos = self.free.partition_point(|(s, _)| *s < block_start);
        if self.free_may_touch {
            // Preserve the original full coalescing after a new arena is added.
            self.free.insert(pos, (block_start, block_size));
            self.free.dedup_by(|next, previous| {
                if previous.0 + previous.1 == next.0 {
                    previous.1 += next.1;
                    true
                } else {
                    false
                }
            });
            self.free_may_touch = false;
            return;
        }

        // With a sorted, coalesced free list, only the inserted block's
        // immediate neighbours can become contiguous.
        if pos > 0 && self.free[pos - 1].0 + self.free[pos - 1].1 == block_start {
            pos -= 1;
            self.free[pos].1 += block_size;
        } else {
            self.free.insert(pos, (block_start, block_size));
        }
        if let Some(&(next, size)) = self.free.get(pos + 1) {
            if self.free[pos].0 + self.free[pos].1 == next {
                self.free[pos].1 += size;
                self.free.remove(pos + 1);
            }
        }
    }

    /// Bind all allocations (including allocations made during loading) to
    /// one device. No virtual arena is charged merely because it is mapped.
    pub fn attach_ram(&mut self, ram: Option<memory_division::MemoryDivision>) -> bool {
        if self
            .ram
            .as_ref()
            .zip(ram.as_ref())
            .is_some_and(|(old, next)| old.same_device(next))
        {
            return true;
        }
        if let Some(next) = &ram {
            if !next.acquire_program(self.page_refs.len() as u32) {
                return false;
            }
        }
        if !self.image_memory.attach_ram(ram.clone()) {
            if let Some(next) = &ram {
                next.release_program(self.page_refs.len() as u32);
            }
            return false;
        }
        if let Some(old) = &self.ram {
            old.release_program(self.page_refs.len() as u32);
        }
        self.ram = ram;
        true
    }
    fn page_range(start: u32, size: u32) -> Option<std::ops::RangeInclusive<u32>> {
        if size == 0 {
            return None;
        }
        Some(start / 4096..=start.checked_add(size - 1)? / 4096)
    }
    fn retain_pages(&mut self, start: u32, size: u32) -> bool {
        let Some(range) = Self::page_range(start, size) else {
            return size == 0;
        };
        let added = range
            .clone()
            .filter(|page| !self.page_refs.contains_key(page))
            .count() as u32;
        if self
            .ram
            .as_ref()
            .is_some_and(|ram| !ram.acquire_program(added))
        {
            return false;
        }
        for page in range {
            *self.page_refs.entry(page).or_default() += 1;
        }
        true
    }
    fn release_pages(&mut self, start: u32, size: u32) {
        let Some(range) = Self::page_range(start, size) else {
            return;
        };
        let mut released = 0;
        for page in range {
            if let Some(count) = self.page_refs.get_mut(&page) {
                *count -= 1;
                if *count == 0 {
                    self.page_refs.remove(&page);
                    released += 1;
                }
            }
        }
        if let Some(ram) = &self.ram {
            ram.release_program(released);
        }
    }
    /// Account resident mappings until their owner releases them.
    pub fn retain_resident(&mut self, start: u32, size: u32) -> bool {
        if !self.retain_pages(start, size) {
            return false;
        }
        self.resident.push((start, size));
        true
    }
    pub fn retain_resident_batch(&mut self, regions: &[(u32, u32)]) -> bool {
        let mut unique = std::collections::HashSet::new();
        for &(start, size) in regions {
            if size == 0 {
                continue;
            }
            let Some(range) = Self::page_range(start, size) else {
                return false;
            };
            unique.extend(range);
        }
        let added = unique
            .iter()
            .filter(|page| !self.page_refs.contains_key(*page))
            .count() as u32;
        if self
            .ram
            .as_ref()
            .is_some_and(|ram| !ram.acquire_program(added))
        {
            return false;
        }
        for &(start, size) in regions {
            if let Some(range) = Self::page_range(start, size) {
                for page in range {
                    *self.page_refs.entry(page).or_default() += 1;
                }
            }
            self.resident.push((start, size));
        }
        true
    }
    pub fn release_resident(&mut self, start: u32, size: u32) {
        if let Some(index) = self.resident.iter().position(|&r| r == (start, size)) {
            self.resident.remove(index);
            self.release_pages(start, size);
        }
    }
    pub fn virtual_bytes(&self) -> u32 {
        self.regions.iter().map(|&(_, size)| size).sum()
    }
    /// CE 4.x reports its 32 MiB private process slot here; the extra
    /// shared allocation arena does not enlarge that private address space.
    pub fn private_virtual_free(&self) -> u32 {
        let mut pages = std::collections::HashSet::new();
        for &(start, len) in &self.free {
            let first = ((start as u64 + 4095) / 4096) as u32;
            let end = start.saturating_add(len).min(0x02000000) / 4096;
            if start >= 0x02000000 {
                continue;
            }
            for page in first..end {
                if !self.page_refs.contains_key(&page) {
                    pages.insert(page);
                }
            }
        }
        pages.len() as u32 * 4096
    }
    pub fn program_pages(&self) -> u32 {
        self.page_refs.len() as u32 + self.image_memory.pages()
    }
    pub fn image_page_budget(
        &self,
    ) -> std::sync::Arc<dyn pocket_cpu::image_pages::ImagePageBudget> {
        self.image_memory.clone()
    }

    /// Try the existing CE process slot before using a separate VA arena.
    /// ARM code in slot zero can branch directly to any other code there.
    pub fn virtual_alloc_in_private_slot(&mut self, size: u32, commit: bool) -> Option<u32> {
        const SLOT_END: u32 = 0x0200_0000;
        let span = size.checked_add(0xffff)? & !0xffff;
        let base = self.free.iter().find_map(|&(start, len)| {
            let base = start.checked_add(0xffff)? & !0xffff;
            let end = base.checked_add(span)?;
            (base != 0 && end <= SLOT_END && end <= start.checked_add(len)?).then_some(base)
        })?;
        self.virtual_alloc(base, size, true, commit)
    }

    /// Page-aligned reservations share the same virtual arenas as the heap,
    /// but consume physical pages only when committed.
    pub fn virtual_alloc(
        &mut self,
        address: u32,
        size: u32,
        reserve: bool,
        commit: bool,
    ) -> Option<u32> {
        if size == 0 || (!reserve && !commit) {
            return None;
        }
        if address != 0 && !reserve {
            let (&base, block) = self.virtual_blocks.iter().find(|&(base, block)| {
                address >= *base
                    && address
                        .checked_add(size)
                        .is_some_and(|end| end <= *base + block.size)
            })?;
            let start = address & !0xfff;
            let end = address.checked_add(size)?.checked_add(4095)? & !0xfff;
            let needed: Vec<u32> = (start / 4096..end / 4096)
                .filter(|p| !block.committed.contains(p))
                .collect();
            if block.backing.is_some() {
                let pages = self.take_virtual_backing(needed.len())?;
                let block = self.virtual_blocks.get_mut(&base)?;
                for (page, backing) in needed.into_iter().zip(pages) {
                    block.committed.insert(page);
                    block.backing.as_mut().unwrap().insert(page, backing);
                }
            } else {
                if self
                    .ram
                    .as_ref()
                    .is_some_and(|ram| !ram.acquire_program(needed.len() as u32))
                {
                    return None;
                }
                let block = self.virtual_blocks.get_mut(&base)?;
                for page in needed {
                    block.committed.insert(page);
                    self.page_refs.insert(page, 1);
                }
            }
            return Some(start);
        }
        let base_requested = if address == 0 { 0 } else { address & !0xffff };
        let offset = if address == 0 {
            0
        } else {
            address - base_requested
        };
        let commit_size = size.checked_add(address & 0xfff)?.checked_add(4095)? & !0xfff;
        let size = size.checked_add(offset)?.checked_add(0xffff)? & !0xffff;
        // Host-backed processes have a separate VA window. Reserving it
        // consumes no arena pages; only a later commit consumes backing.
        if self.ram.is_none()
            && (address == 0 || (HOST_VIRTUAL_BASE..HOST_VIRTUAL_END).contains(&base_requested))
        {
            let mut base = if address == 0 {
                HOST_VIRTUAL_BASE
            } else {
                base_requested
            };
            let mut blocks: Vec<_> = self
                .virtual_blocks
                .iter()
                .map(|(&b, v)| (b, v.size))
                .collect();
            blocks.sort_unstable();
            for (other, len) in blocks {
                if base.checked_add(size)? <= other {
                    break;
                }
                if base < other.checked_add(len)? && base.checked_add(size)? > other {
                    if address != 0 {
                        return None;
                    }
                    base = other.checked_add(len)?;
                }
            }
            if base.checked_add(size)? > HOST_VIRTUAL_END {
                return None;
            }
            self.virtual_blocks.insert(
                base,
                VirtualBlock {
                    size,
                    committed: Default::default(),
                    backing: Some(HashMap::new()),
                    allocation_protect: 0,
                    protection: HashMap::new(),
                },
            );
            if commit {
                let start = if address == 0 { base } else { address & !0xfff };
                if self
                    .virtual_alloc(start, commit_size, false, true)
                    .is_none()
                {
                    self.virtual_blocks.remove(&base);
                    return None;
                }
            }
            return Some(base);
        }
        for i in 0..self.free.len() {
            let (start, len) = self.free[i];
            let base = if address == 0 {
                start.checked_add(0xffff)? & !0xffff
            } else {
                base_requested
            };
            let end = base.checked_add(size)?;
            if base < start || end > start.checked_add(len)? {
                continue;
            }
            let commit_start = if address == 0 { base } else { address & !0xfff };
            if commit && !self.retain_pages(commit_start, commit_size) {
                return None;
            }
            self.free.remove(i);
            if base > start {
                self.free.push((start, base - start));
            }
            if end < start + len {
                self.free.push((end, start + len - end));
            }
            self.free.sort_unstable_by_key(|r| r.0);
            self.virtual_blocks.insert(
                base,
                VirtualBlock {
                    size,
                    backing: None,
                    allocation_protect: 0,
                    protection: HashMap::new(),
                    committed: if commit {
                        (commit_start / 4096..(commit_start + commit_size) / 4096).collect()
                    } else {
                        Default::default()
                    },
                },
            );
            return Some(base);
        }
        None
    }
    pub fn virtual_block(
        &self,
        address: u32,
    ) -> Option<(u32, u32, std::collections::HashSet<u32>)> {
        self.virtual_blocks
            .iter()
            .find(|&(base, block)| address >= *base && address < *base + block.size)
            .map(|(&base, block)| (base, block.size, block.committed.clone()))
    }
    pub fn virtual_free(&mut self, address: u32, size: u32, release: bool) -> bool {
        if release {
            if size != 0 {
                return false;
            }
            let Some(block) = self.virtual_blocks.remove(&address) else {
                return false;
            };
            if let Some(backing) = block.backing {
                self.return_virtual_backing(backing.into_values().collect());
            } else {
                for page in block.committed {
                    self.release_pages(page * 4096, 4096);
                }
                self.free.push((address, block.size));
            }
            self.free.sort_unstable_by_key(|r| r.0);
            let mut merged: Vec<(u32, u32)> = Vec::new();
            for (start, len) in self.free.drain(..) {
                if let Some(last) = merged.last_mut() {
                    if last.0 + last.1 == start {
                        last.1 += len;
                        continue;
                    }
                }
                merged.push((start, len));
            }
            self.free = merged;
            return true;
        }
        let Some((&base, block)) = self
            .virtual_blocks
            .iter()
            .find(|&(base, block)| address >= *base && address < *base + block.size)
        else {
            return false;
        };
        if size == 0 && address != base {
            return false;
        }
        let start = address & !0xfff;
        let Some(end) = (if size == 0 {
            Some(base + block.size)
        } else {
            address
                .checked_add(size)
                .and_then(|end| end.checked_add(4095))
                .map(|end| end & !0xfff)
        }) else {
            return false;
        };
        if end > base + block.size {
            return false;
        }
        let removed: Vec<u32> = (start / 4096..end / 4096)
            .filter(|p| block.committed.contains(p))
            .collect();
        let mut backing_pages = Vec::new();
        for page in removed {
            let block = self.virtual_blocks.get_mut(&base).unwrap();
            block.committed.remove(&page);
            block.protection.remove(&page);
            if let Some(backing) = &mut block.backing {
                backing_pages.push(backing.remove(&page).unwrap());
            } else {
                self.release_pages(page * 4096, 4096);
            }
        }
        self.return_virtual_backing(backing_pages);
        true
    }

    pub fn set_virtual_allocation_protect(&mut self, base: u32, protect: u32) {
        if let Some(block) = self.virtual_blocks.get_mut(&base) {
            block.allocation_protect = protect;
        }
    }
    pub fn set_virtual_page_protect(&mut self, address: u32, size: u32, protect: u32) {
        if let Some((_, block)) = self
            .virtual_blocks
            .iter_mut()
            .find(|(base, block)| address >= **base && address < **base + block.size)
        {
            for page in address / 4096..(address + size) / 4096 {
                if block.committed.contains(&page) {
                    block.protection.insert(page, protect);
                }
            }
        }
    }
    /// MEMORY_BASIC_INFORMATION, ending at the next state/protection transition.
    pub fn query_virtual(&self, address: u32) -> Option<[u32; 7]> {
        let Some((&base, block)) = self
            .virtual_blocks
            .iter()
            .find(|&(base, block)| address >= *base && address < *base + block.size)
        else {
            // Independent host-backed VA is owned by this allocator even in
            // its free gaps. A free query starts at the queried page, never at
            // an earlier coarse boundary that may contain a live reservation.
            if self.ram.is_none() && (HOST_VIRTUAL_BASE..HOST_VIRTUAL_END).contains(&address) {
                let page = address & !0xfff;
                let end = self
                    .virtual_blocks
                    .keys()
                    .copied()
                    .filter(|&base| base > page && base < HOST_VIRTUAL_END)
                    .min()
                    .unwrap_or(HOST_VIRTUAL_END);
                return Some([page, 0, 0, end - page, 0x10000, 0, 0]);
            }
            return None;
        };
        let first = address / 4096;
        let committed = block.committed.contains(&first);
        let protect = if committed {
            *block.protection.get(&first).unwrap_or(&4)
        } else {
            0
        };
        let mut end = first + 1;
        while end < (base + block.size) / 4096 {
            if block.committed.contains(&end) != committed {
                break;
            }
            if committed && *block.protection.get(&end).unwrap_or(&4) != protect {
                break;
            }
            end += 1;
        }
        Some([
            first * 4096,
            base,
            block.allocation_protect,
            (end - first) * 4096,
            if committed { 0x1000 } else { 0x2000 },
            protect,
            0x20000,
        ])
    }

    /// Independent VA mappings must be created/unmapped by the CPU backend.
    pub fn external_virtual_block(&self, address: u32) -> bool {
        self.virtual_blocks.iter().any(|(&base, block)| {
            address >= base && address < base + block.size && block.backing.is_some()
        })
    }

    /// Free RAM includes uncommitted reservations in the original arenas.
    /// Independent VA reservations never enter the arena free list at all.
    pub fn physical_free_bytes(&self) -> u32 {
        let reserved: u64 = self
            .virtual_blocks
            .values()
            .filter(|b| b.backing.is_none())
            .map(|b| u64::from(b.size) - b.committed.len() as u64 * 4096)
            .sum();
        (u64::from(self.free_bytes()) + reserved).min(u64::from(self.capacity_bytes())) as u32
    }

    // Reserve page-aligned accounting tokens from any number of free arena
    // extents. Build a complete plan before changing state (commit is atomic).
    fn take_virtual_backing(&mut self, count: usize) -> Option<Vec<u32>> {
        let mut remaining = count;
        let mut plan = Vec::new();
        for &(start, len) in &self.free {
            let first = start.checked_add(4095)? & !4095;
            let end = (start + len) & !4095;
            let available = end.saturating_sub(first) as usize / 4096;
            let take = remaining.min(available);
            if take > 0 {
                plan.push((first, take as u32 * 4096));
                remaining -= take;
            }
            if remaining == 0 {
                break;
            }
        }
        if remaining != 0 {
            return None;
        }
        let mut acquired = Vec::new();
        for &(start, len) in &plan {
            if !self.retain_pages(start, len) {
                for (start, len) in acquired {
                    self.release_pages(start, len);
                }
                return None;
            }
            acquired.push((start, len));
        }
        let mut pages = Vec::with_capacity(count);
        for (start, len) in plan {
            let index = self
                .free
                .iter()
                .position(|&(s, n)| start >= s && start + len <= s + n)
                .unwrap();
            let (old, old_len) = self.free.remove(index);
            if old < start {
                self.free.push((old, start - old));
            }
            if start + len < old + old_len {
                self.free.push((start + len, old + old_len - start - len));
            }
            pages.extend(start / 4096..(start + len) / 4096);
        }
        self.free.sort_unstable_by_key(|r| r.0);
        Some(pages)
    }

    fn return_virtual_backing(&mut self, pages: Vec<u32>) {
        for page in pages {
            self.release_pages(page * 4096, 4096);
            self.free.push((page * 4096, 4096));
        }
        self.free.sort_unstable_by_key(|r| r.0);
        let mut merged: Vec<(u32, u32)> = Vec::new();
        for (start, len) in self.free.drain(..) {
            if let Some(last) = merged.last_mut() {
                if last.0 + last.1 == start {
                    last.1 += len;
                    continue;
                }
            }
            merged.push((start, len));
        }
        self.free = merged;
    }

    pub fn has_private_arena(&self) -> bool {
        self.regions
            .iter()
            .any(|(start, size)| *start < 0x0200_0000 && *size > 0)
    }

    /// Capacity of the mapped allocation arenas, independent of host RAM size.
    pub fn capacity_bytes(&self) -> u32 {
        self.regions
            .iter()
            .map(|(_, size)| u64::from(*size))
            .sum::<u64>()
            .min(u64::from(u32::MAX)) as u32
    }

    pub fn free_bytes(&self) -> u32 {
        self.free.iter().map(|(_, s)| *s).sum()
    }
}

/// Shared thread handoff for floating-point control and callee-preserved data.
pub fn switch_thread_fp(
    cpu: &mut dyn Cpu,
    statuses: &mut HashMap<usize, u32>,
    values: &mut HashMap<usize, [u64; 8]>,
    current: usize,
    next: usize,
) -> Result<(), KernelError> {
    let status = cpu.read_fpscr()?;
    let data = cpu.read_nonvolatile_vfp()?;
    cpu.write_fpscr(statuses.get(&next).copied().unwrap_or(0))?;
    cpu.write_nonvolatile_vfp(&values.get(&next).copied().unwrap_or([0; 8]))?;
    statuses.insert(current, status);
    values.insert(current, data);
    Ok(())
}

/// Fake `HMODULE` for the resident `ole32.dll` compatibility module.
pub const SDLAUNCH_MODULE_HANDLE: u32 = 0x1000_0009;
pub const OLE32_MODULE_HANDLE: u32 = 0x1000_0007;
pub const WININET_MODULE_HANDLE: u32 = 0x1000_000b;
pub const WINSOCK_MODULE_HANDLE: u32 = 0x1000_0011;
pub const WS2_MODULE_HANDLE: u32 = 0x1000_000a;
pub const NOTE_PRJ_MODULE_HANDLE: u32 = 0x1000_000c;
/// Fake `HMODULE` for `libGLES_CM.dll`, the Common profile.
pub const GLES_CM_MODULE_HANDLE: u32 = 0x1000_0004;
/// Fake `HMODULE` for `libGLES_CL.dll`, the Common-Lite profile.
pub const GLES_CL_MODULE_HANDLE: u32 = 0x1000_0005;
/// Standalone EGL library; shares the client libraries' EGL implementation.
pub const EGL_MODULE_HANDLE: u32 = 0x1000_000d;
pub const HTCSENSOR_MODULE_HANDLE: u32 = 0x1000_000e;
/// Direct3D Mobile factory module.
pub const D3DM_MODULE_HANDLE: u32 = 0x1000_0012;
/// Internal COM thunks are not DLL exports.
pub const D3DM_COM_HANDLE: u32 = 0x1000_0013;
pub const DDRAW_MODULE_HANDLE: u32 = 0x1000_0003;
/// Fake `HMODULE` for the Hekkus Sound System compatibility layer.
pub const HSS_MODULE_HANDLE: u32 = 0x1000_0006;
/// Fake HMODULE for the resident `aygshell.dll` compatibility module.
pub const AYGSHELL_MODULE_HANDLE: u32 = 0x1000_0008;
pub const TOOLHELP_MODULE_HANDLE: u32 = 0x1000_000f;
pub const GLES2_MODULE_HANDLE: u32 = 0x1000_0010;

/// The whole emulated process state owned by the kernel.
fn build_dynamic_exports(thunks: &[Thunk]) -> HashMap<u32, HashMap<String, u32>> {
    let mut exports = HashMap::new();
    let mut coredll = HashMap::new();
    let mut ddraw = HashMap::new();
    let mut gx = HashMap::new();
    let mut commctrl = HashMap::new();
    let mut ole32 = HashMap::new();
    // The OpenGL ES client libraries are imported purely by ordinal, so
    // the `friendly_name` the dispatcher attached during load is the
    // only thing that makes `GetProcAddress("glDrawElements")` work.
    let mut aygshell = HashMap::new();
    let mut gles_cm = HashMap::new();
    let mut gles_cl = HashMap::new();
    let mut egl = HashMap::new();
    for thunk in thunks {
        let name = match (&thunk.binding, &thunk.friendly_name) {
            (_, Some(name)) => name.clone(),
            (ImportBinding::Name(name), _) => name.clone(),
            (ImportBinding::Ordinal(ord), _) => format!("#{ord}"),
        };
        if let Some(&(_, handle)) = device_settings::CPL_MODULES
            .iter()
            .find(|(dll, _)| thunk.dll.eq_ignore_ascii_case(dll))
        {
            exports
                .entry(handle)
                .or_insert_with(HashMap::new)
                .insert(name, thunk.thunk_va);
        } else if thunk.dll.eq_ignore_ascii_case("coredll.dll") {
            coredll.insert(name, thunk.thunk_va);
            if let ImportBinding::Ordinal(ord) = &thunk.binding {
                coredll.insert(format!("#{}", ord), thunk.thunk_va);
            }
        } else if thunk.dll.eq_ignore_ascii_case("d3dm.dll") {
            let table = exports.entry(D3DM_MODULE_HANDLE).or_default();
            table.insert(name, thunk.thunk_va);
            table.insert("#1".into(), thunk.thunk_va);
        } else if thunk.dll == "d3dm.com" {
            exports
                .entry(D3DM_COM_HANDLE)
                .or_default()
                .insert(name, thunk.thunk_va);
        } else if thunk.dll.eq_ignore_ascii_case("ddraw.dll") {
            ddraw.insert(name.clone(), thunk.thunk_va);
        } else if thunk.dll.eq_ignore_ascii_case("gx.dll") {
            gx.insert(name.clone(), thunk.thunk_va);
            if let ImportBinding::Ordinal(ord) = &thunk.binding {
                gx.insert(format!("#{}", ord), thunk.thunk_va);
            }
        } else if thunk.dll.eq_ignore_ascii_case("commctrl.dll") {
            commctrl.insert(name.clone(), thunk.thunk_va);
            if let ImportBinding::Ordinal(ord) = &thunk.binding {
                commctrl.insert(format!("#{}", ord), thunk.thunk_va);
            }
        } else if thunk.dll.eq_ignore_ascii_case("aygshell.dll") {
            aygshell.insert(name.clone(), thunk.thunk_va);
            if let ImportBinding::Ordinal(ord) = &thunk.binding {
                aygshell.insert(format!("#{ord}"), thunk.thunk_va);
            }
        } else if thunk.dll.eq_ignore_ascii_case("libglesv2.dll") {
            exports
                .entry(GLES2_MODULE_HANDLE)
                .or_insert_with(HashMap::new)
                .insert(name, thunk.thunk_va);
        } else if thunk.dll.eq_ignore_ascii_case("toolhelp.dll") {
            exports
                .entry(TOOLHELP_MODULE_HANDLE)
                .or_insert_with(HashMap::new)
                .insert(name, thunk.thunk_va);
        } else if thunk.dll.eq_ignore_ascii_case("htcsensorsdk.dll") {
            exports
                .entry(HTCSENSOR_MODULE_HANDLE)
                .or_insert_with(HashMap::new)
                .insert(name, thunk.thunk_va);
        } else if thunk.dll.eq_ignore_ascii_case("hss.dll") {
            let table = exports
                .entry(HSS_MODULE_HANDLE)
                .or_insert_with(HashMap::new);
            table.insert(name.clone(), thunk.thunk_va);
            if let ImportBinding::Ordinal(ord) = &thunk.binding {
                table.insert(format!("#{ord}"), thunk.thunk_va);
            }
        } else if thunk.dll.eq_ignore_ascii_case("sdlaunch.dll") {
            exports
                .entry(SDLAUNCH_MODULE_HANDLE)
                .or_insert_with(HashMap::new)
                .insert(name, thunk.thunk_va);
        } else if thunk.dll.eq_ignore_ascii_case("wininet.dll") {
            exports
                .entry(WININET_MODULE_HANDLE)
                .or_insert_with(HashMap::new)
                .insert(name, thunk.thunk_va);
        } else if thunk.dll.eq_ignore_ascii_case("ws2.dll")
            || thunk.dll.eq_ignore_ascii_case("winsock.dll")
        {
            // The CE libraries share named APIs but have different ordinal tables.
            let module = if thunk.dll.eq_ignore_ascii_case("winsock.dll") {
                WINSOCK_MODULE_HANDLE
            } else {
                WS2_MODULE_HANDLE
            };
            let table = exports.entry(module).or_insert_with(HashMap::new);
            table.insert(name, thunk.thunk_va);
            if let ImportBinding::Ordinal(ord) = &thunk.binding {
                table.insert(format!("#{ord}"), thunk.thunk_va);
            }
        } else if thunk.dll.eq_ignore_ascii_case("note_prj.dll") {
            exports
                .entry(NOTE_PRJ_MODULE_HANDLE)
                .or_insert_with(HashMap::new)
                .insert(name, thunk.thunk_va);
        } else if thunk.dll.eq_ignore_ascii_case("ole32.dll") {
            ole32.insert(name.clone(), thunk.thunk_va);
        } else if thunk.dll.eq_ignore_ascii_case("libegl.dll") {
            egl.insert(name, thunk.thunk_va);
        } else if thunk.dll.eq_ignore_ascii_case("libgles_cm.dll")
            || thunk.dll.eq_ignore_ascii_case("libgles_cl.dll")
        {
            let table = if thunk.dll.eq_ignore_ascii_case("libgles_cm.dll") {
                &mut gles_cm
            } else {
                &mut gles_cl
            };
            table.insert(name.clone(), thunk.thunk_va);
            if let ImportBinding::Ordinal(ord) = &thunk.binding {
                table.insert(format!("#{ord}"), thunk.thunk_va);
                table.insert(format!("ord:{ord}"), thunk.thunk_va);
            }
        }
    }
    if !aygshell.is_empty() {
        exports.insert(AYGSHELL_MODULE_HANDLE, aygshell);
    }
    if !coredll.is_empty() {
        exports.insert(0x1000_0000, coredll);
    }
    if !ddraw.is_empty() {
        exports.insert(DDRAW_MODULE_HANDLE, ddraw);
    }
    if !commctrl.is_empty() {
        exports.insert(0x1000_0002, commctrl);
    }
    if !gx.is_empty() {
        exports.insert(0x1000_0001, gx);
    }
    if !gles_cm.is_empty() {
        exports.insert(GLES_CM_MODULE_HANDLE, gles_cm);
    }
    if !gles_cl.is_empty() {
        exports.insert(GLES_CL_MODULE_HANDLE, gles_cl);
    }
    if !egl.is_empty() {
        exports.insert(EGL_MODULE_HANDLE, egl);
    }
    if !ole32.is_empty() {
        exports.insert(OLE32_MODULE_HANDLE, ole32);
    }
    exports
}
pub struct Process {
    pub image: LoadedImage,
    pub executable_fingerprint: Option<[u8; 32]>,
    pub thunks: Vec<Thunk>,
    pub thunk_by_va: HashMap<u32, usize>,
    pub stack_top: u32,
    pub stack_size: u32,
    pub state: KernelState,
}

impl Process {
    /// Map the image and synthesize thunks. Does **not** start the
    /// CPU.
    ///
    /// `dispatcher` is consulted at IAT install time so trivially
    /// constant-returning handlers (`zero_returning` / `one_returning`)
    /// can be patched directly into the IAT as `mov r0, #imm; bx lr`
    /// native thunks. Those imports then run inside the JIT without
    /// any callback overhead. Pass an empty stub dispatcher (e.g.
    /// [`NullDispatcher`]) if no API layer is installed yet — every
    /// import will then take the regular hooked dispatcher path at
    /// runtime.
    pub fn map_into(
        image: LoadedImage,
        cpu: &mut dyn Cpu,
        ordinal_resolver: &dyn Fn(&str, u16) -> Option<String>,
        dispatcher: &dyn Dispatcher,
    ) -> Result<Self, KernelError> {
        Self::map_into_with_ce_layout(image, cpu, ordinal_resolver, dispatcher, None)
    }

    pub fn map_into_with_ce_layout(
        mut image: LoadedImage,
        cpu: &mut dyn Cpu,
        ordinal_resolver: &dyn Fn(&str, u16) -> Option<String>,
        dispatcher: &dyn Dispatcher,
        rom_data_start: Option<u32>,
    ) -> Result<Self, KernelError> {
        let high_resolution_aware = image.high_resolution_aware();
        image.ce_entry_thumb = image.ce_pdata_entry_uses_thumb();
        if let Some(runtime) = image.managed_runtime.as_deref() {
            return Err(KernelError::Loader(format!(
                "managed PE requires a .NET Compact Framework runtime ({runtime}); the native PocketHLE-Reborn loader accepts ARM/MIPS WinCE images"
            )));
        }
        if !matches!(
            image.machine,
            pocket_pe::machine::ARM
                | pocket_pe::machine::THUMB
                | pocket_pe::machine::ARMNT
                | pocket_pe::machine::MIPS_R3000
                | pocket_pe::machine::MIPS_R4000
        ) {
            return Err(KernelError::Loader(format!(
                "unsupported executable machine 0x{:04x}; PocketHLE-Reborn's CPU backend executes ARM and MIPS WinCE images only",
                image.machine
            )));
        }
        if cpu.arch() == Arch::Arm {
            image.bind_sdl_gapi_activation(SDL_GAPI_ACTIVATE_VA);
        }
        // Reserve image sections; IAT writes and the first guest access page them in.
        let image_memory = std::sync::Arc::new(image_memory::ImageMemory::default());
        let mut eager_images = Vec::new();
        for s in &image.sections {
            let prot = image_memory::image_section_protection(image.machine, image.subsystem, s);
            let aligned = pocket_cpu::round_up_to_page(s.virtual_size.max(s.data.len() as u32));
            if aligned == 0 {
                continue;
            }
            if !cpu.map_image_region(
                image.image_base + s.virtual_address,
                aligned,
                prot,
                &s.data,
                image_memory.clone(),
            )? {
                eager_images.push((image.image_base + s.virtual_address, aligned));
            }
            log::debug!(
                "mapped section {:>8} va=0x{:08x} size=0x{:x} prot={:?}",
                s.name,
                image.image_base + s.virtual_address,
                aligned,
                prot
            );
        }

        // WinCE ARM images also address their process-slot view through
        // low slot-relative pointers during CRT startup.
        //
        // Only worth aliasing when the image is based *above* slot 0.
        // An image based at 0x10000 (the default for Windows Mobile
        // EXEs) already has its sections mapped exactly where the
        // slot-relative view would put them, so the alias would be the
        // identity — and `mem_map` fails outright on the overlap,
        // which is what used to abort the load for any image whose
        // sections reach past 0x30000 (COD2's `.data` alone is 3 MiB).
        let slot_alias_end = SLOT_ALIAS_BASE + SLOT_ALIAS_SIZE;
        let image_overlaps_slot = image.sections.iter().any(|s| {
            let start = image.image_base.saturating_add(s.virtual_address);
            let size = pocket_cpu::round_up_to_page(s.virtual_size.max(s.data.len() as u32));
            start < slot_alias_end && start.saturating_add(size) > SLOT_ALIAS_BASE
        });
        let slot_alias_mapped = !image_overlaps_slot;
        if slot_alias_mapped {
            cpu.map_region(
                SLOT_ALIAS_BASE,
                SLOT_ALIAS_SIZE,
                Prot::READ | Prot::WRITE | Prot::EXEC,
            )?;
            for section in &image.sections {
                let alias = SLOT_ALIAS_BASE.saturating_add(section.virtual_address);
                let size = pocket_cpu::round_up_to_page(
                    section.virtual_size.max(section.data.len() as u32),
                );
                if alias >= SLOT_ALIAS_BASE && alias.saturating_add(size) <= slot_alias_end {
                    cpu.write_mem(alias, &section.data)?;
                }
            }
        }

        // 2. Allocate a thunk pool and patch the IAT to point into it.
        let thunk_count = image.imports.len() as u32;
        let thunk_size = pocket_cpu::round_up_to_page(thunk_count * THUNK_STRIDE).max(0x1000);
        cpu.map_region(THUNK_REGION_BASE, thunk_size, Prot::READ | Prot::EXEC)?;
        // Map the host-managed tick page (read-only from the guest's
        // POV — the host updates it via `cpu.write_mem` between
        // slices). The native `GetTickCount` thunk does a plain
        // `LDR` from this page, so it must be mapped before any
        // guest code runs. Mapping it `READ | WRITE` rather than
        // `READ` only, because Unicorn's `mem_write` on a strictly
        // read-only mapping fails on some host kernels. A separate portion
        // of this page also holds the bounded native copy helper.
        cpu.map_region(
            native_thunks::TICK_PAGE_VA,
            0x1000,
            Prot::READ | Prot::WRITE | Prot::EXEC,
        )?;
        cpu.write_mem(native_thunks::TICK_PAGE_VA, &[0u8; 16])?;
        if cpu.arch() == Arch::Arm {
            native_thunks::install_small_copy_helper(cpu)?;
        }
        let mut thunks = Vec::with_capacity(image.imports.len());
        let mut thunk_by_va = HashMap::with_capacity(image.imports.len());
        // Thunk slots that trap into the dispatcher, in ascending
        // address order. Collected rather than hooked one at a time so
        // that contiguous runs can be installed as a single ranged
        // hook — see `install_coalesced_code_hooks`.
        let mut hooked_slots: Vec<u32> = Vec::with_capacity(image.imports.len());
        for (i, imp) in image.imports.iter().enumerate() {
            let thunk_va = THUNK_REGION_BASE + (i as u32) * THUNK_STRIDE;
            let friendly_name = match &imp.binding {
                ImportBinding::Name(n) => Some(n.clone()),
                ImportBinding::Ordinal(o) => ordinal_resolver(&imp.dll, *o),
            };
            // Pure-arithmetic CRT helpers (`__rt_sdiv`, `__adds`,
            // `__stoi`, …) get patched with hand-rolled native ARM /
            // VFP code so the JIT executes them inline with zero
            // callback overhead. Everything else falls back to the
            // original `bx lr` + code-hook path so the dispatcher can
            // service the call from Rust.
            let native_name: Option<&str> = match (&imp.binding, &friendly_name) {
                (_, Some(n)) => Some(n.as_str()),
                (ImportBinding::Name(n), _) => Some(n.as_str()),
                _ => None,
            };
            let native =
                if image.machine == machine::MIPS_R3000 || image.machine == machine::MIPS_R4000 {
                    native_name.and_then(|name| native_thunks::mips_thunk_for(&imp.dll, name))
                } else {
                    native_name.and_then(|n| native_thunks::native_thunk_at(&imp.dll, n, thunk_va))
                };
            let fallback_offset = if native.is_some() {
                native_name.and_then(|name| native_thunks::hybrid_fallback_offset(&imp.dll, name))
            } else {
                None
            };
            // Build the thunk metadata up front so we can query the
            // dispatcher for a constant-return shortcut.
            let thunk = Thunk {
                thunk_va,
                iat_va: imp.iat_va,
                dll: imp.dll.clone(),
                binding: imp.binding.clone(),
                friendly_name,
            };
            // Pure constant-returning stubs (`zero_returning` /
            // `one_returning`) get a `mov r0, #imm; bx lr` patched
            // into the IAT instead of a code hook. That removes the
            // hook + dispatch round-trip on every call — in Derby's
            // hot loop, 33% of API calls (TranslateMessage,
            // TranslateAcceleratorW, DefWindowProcW) hit this path.
            let constant = if native.is_none() && cpu.arch() == Arch::Arm {
                dispatcher
                    .constant_for(&thunk)
                    .and_then(native_thunks::constant_return_thunk)
            } else {
                None
            };
            let inline_arithmetic = match thunk.friendly_name.as_deref() {
                Some(name) if native.is_none() && constant.is_none() => {
                    native_thunks::install_inline_arithmetic64(cpu, thunk_va, &imp.dll, name)?
                }
                _ => false,
            };
            if inline_arithmetic {
                // Register-only helper handled inside the CPU run loop.
            } else if let Some(words) = native.or(constant) {
                let bytes = native_thunks::thunk_bytes(&words);
                cpu.write_mem(thunk_va, &bytes)?;
                if let Some(offset) = fallback_offset {
                    let fallback = thunk_va + offset;
                    cpu.add_code_hook(fallback)?;
                    thunk_by_va.insert(fallback, i);
                }
            } else {
                let mut buf = [0u8; THUNK_STRIDE as usize];
                let stub = return_stub_bytes(cpu.arch());
                for (chunk, bytes) in buf.chunks_exact_mut(8).zip(stub.chunks_exact(8)) {
                    chunk.copy_from_slice(bytes);
                }
                cpu.write_mem(thunk_va, &buf)?;
                hooked_slots.push(thunk_va);
            }
            let mut iat_bytes = [0u8; 4];
            LittleEndian::write_u32(&mut iat_bytes, thunk_va);
            cpu.write_mem(imp.iat_va, &iat_bytes)?;
            let alias_iat = SLOT_ALIAS_BASE.wrapping_add(imp.iat_va.wrapping_sub(image.image_base));
            if slot_alias_mapped && (SLOT_ALIAS_BASE..slot_alias_end).contains(&alias_iat) {
                cpu.write_mem(alias_iat, &iat_bytes)?;
            }
            thunks.push(thunk);
            thunk_by_va.insert(thunk_va, i);
        }

        let mut dynamic_exports_to_add = Vec::new();
        for dll in [
            "aygshell.dll",
            "coredll.dll",
            "commctrl.dll",
            "gx.dll",
            "ddraw.dll",
            "libgles_cm.dll",
            "libgles_cl.dll",
            "libegl.dll",
            "libglesv2.dll",
            "hss.dll",
            "htcsensorsdk.dll",
            "ole32.dll",
            "sdlaunch.dll",
            "ws2.dll",
            "wininet.dll",
            "note_prj.dll",
            "toolhelp.dll",
        ]
        .into_iter()
        .chain(device_settings::CPL_MODULES.iter().map(|&(dll, _)| dll))
        .chain(["winsock.dll", "d3dm.dll", "d3dm.com"])
        {
            dynamic_exports_to_add.extend(
                dispatcher
                    .dynamic_names(dll)
                    .into_iter()
                    .map(|name| (dll.to_string(), name)),
            );
        }
        let dynamic_base = THUNK_REGION_BASE + thunk_size + 0x1000;
        if !dynamic_exports_to_add.is_empty() {
            let pool_overflow =
                || KernelError::Loader("dynamic export thunk pool is too large".into());
            let code_size = u32::try_from(dynamic_exports_to_add.len())
                .ok()
                .and_then(|slots| slots.checked_mul(THUNK_STRIDE))
                .ok_or_else(pool_overflow)?;
            let dynamic_size = code_size
                .checked_next_multiple_of(0x1000)
                .ok_or_else(pool_overflow)?;
            dynamic_base
                .checked_add(dynamic_size)
                .ok_or_else(pool_overflow)?;
            // Unicorn temporarily lifts RX protection on host writes. Publish
            // the contiguous thunk pool together to avoid a protection change
            // for every export when a CE child process starts.
            let mut thunk_code = Vec::new();
            thunk_code
                .try_reserve_exact(code_size as usize)
                .map_err(|_| {
                    KernelError::Loader("cannot allocate dynamic export thunk code".into())
                })?;
            cpu.map_region(dynamic_base, dynamic_size, Prot::READ | Prot::EXEC)?;
            let return_stub = return_stub_bytes(cpu.arch());
            for (index, (dll, name)) in dynamic_exports_to_add.into_iter().enumerate() {
                let thunk_va = dynamic_base + index as u32 * THUNK_STRIDE;
                // GetProcAddress can resolve CRT helpers by name or ordinal.
                // Match the ARM fast paths used by static imports for hot
                // helpers (Ferrari GT uses the ordinal form).
                let arm_ordinal_name =
                    if cpu.arch() == Arch::Arm && dll.eq_ignore_ascii_case("coredll.dll") {
                        name.strip_prefix('#')
                            .or_else(|| name.strip_prefix("ord:"))
                            .and_then(|ordinal| ordinal.parse().ok())
                            .and_then(|ordinal| ordinal_resolver(&dll, ordinal))
                    } else {
                        None
                    };
                let arm_native_name = arm_ordinal_name.as_deref().unwrap_or(&name);
                let inline_name = if arm_ordinal_name.as_deref() == Some("sqrtf") {
                    "sqrtf"
                } else {
                    &name
                };
                let native = if cpu.arch() == Arch::Mips {
                    native_thunks::mips_thunk_for(&dll, &name).map(|words| (None, words))
                } else if cpu.arch() == Arch::Arm
                    && (native_thunks::hybrid_fallback_offset(&dll, &name).is_some()
                        || (dll.eq_ignore_ascii_case("coredll.dll")
                            && (matches!(name.as_str(), "__i64tod" | "__u64tod")
                                || matches!(
                                    arm_native_name,
                                    "__adds"
                                        | "__subs"
                                        | "__muls"
                                        | "__itos"
                                        | "__stoi"
                                        | "__ll_mul"
                                ))))
                {
                    native_thunks::native_thunk_at(&dll, arm_native_name, thunk_va)
                        .map(|words| (native_thunks::hybrid_fallback_offset(&dll, &name), words))
                } else {
                    None
                };
                if let Some((offset, words)) = native {
                    thunk_code.extend_from_slice(&native_thunks::thunk_bytes(&words));
                    if let Some(offset) = offset {
                        let fallback = thunk_va + offset;
                        cpu.add_code_hook(fallback)?;
                        thunk_by_va.insert(fallback, thunks.len());
                    }
                } else {
                    // This is also the byte sequence of an inline arithmetic
                    // thunk. Its CPU-local hook remains the sole handler.
                    for _ in 0..THUNK_STRIDE as usize / return_stub.len() {
                        thunk_code.extend_from_slice(&return_stub);
                    }
                    if !native_thunks::install_inline_arithmetic64(
                        cpu,
                        thunk_va,
                        &dll,
                        inline_name,
                    )? {
                        hooked_slots.push(thunk_va);
                    }
                }
                thunks.push(Thunk {
                    thunk_va,
                    iat_va: 0,
                    dll,
                    binding: ImportBinding::Name(name.clone()),
                    friendly_name: Some(name),
                });
                thunk_by_va.insert(thunk_va, thunks.len() - 1);
            }
            cpu.write_mem(dynamic_base, &thunk_code)?;
        }
        install_coalesced_code_hooks(cpu, &hooked_slots)?;

        // 3. Map a stack.
        let private_layout = private_process_layout(&image);
        let (stack_base, stack_size, stack_top) = private_layout
            .map(|layout| (layout.0, layout.1, layout.0 + layout.1))
            .unwrap_or((
                DEFAULT_STACK_TOP - DEFAULT_STACK_SIZE,
                DEFAULT_STACK_SIZE,
                DEFAULT_STACK_TOP,
            ));
        let dynamic_exports = build_dynamic_exports(&thunks);
        // Keep one writable guard page below the nominal stack base.
        // ARM prologues may pre-decrement SP before the first store, and
        // Total Commander reaches exactly that boundary during startup.
        cpu.map_region(
            stack_base - 0x2000,
            stack_size + 0x2000,
            Prot::READ | Prot::WRITE,
        )?;
        cpu.write_reg(ArmReg::Sp, stack_top - 16)?;
        cpu.write_reg(ArmReg::Lr, PROCESS_EXIT_TRAMPOLINE_VA)?;
        if image.machine != machine::MIPS_R3000
            && image.machine != machine::MIPS_R4000
            && image_uses_thumb_entry(cpu, &image)?
        {
            let cpsr = cpu.read_reg(ArmReg::Cpsr)? | (1 << 5);
            cpu.write_reg(ArmReg::Cpsr, cpsr)?;
            log::debug!("starting Thumb-mode entry with CPSR.T set");
        }

        // 4. Map the ordinary process heap. Legacy ARM CE software can
        // load code into malloc storage. Virtual allocations retain the
        // protections requested by the guest.
        let mapped_views = file_mapping::MappedViews::for_image(image.machine, image.subsystem);
        let mut heap_prot = Prot::READ | Prot::WRITE;
        if image_memory::legacy_arm_ce(image.machine, image.subsystem) {
            heap_prot |= Prot::EXEC;
        }
        cpu.map_region(HEAP_BASE, HEAP_SIZE, heap_prot)?;
        let mut heap = if let Some((_, _, heap_base)) = private_layout {
            let heap_size = rom_data_start
                .unwrap_or(0x0200_0000)
                .checked_sub(heap_base)
                .filter(|&size| size != 0 && size & 0xfff == 0)
                .ok_or_else(|| KernelError::Loader("CE process stack overlaps ROM data".into()))?;
            cpu.map_region(heap_base, heap_size, heap_prot)?;
            let mut heap = Heap::new(heap_base, heap_size);
            heap.add_region(HEAP_BASE, HEAP_SIZE);
            heap
        } else {
            Heap::new(HEAP_BASE, HEAP_SIZE)
        };

        heap.image_memory = image_memory;
        for (start, bytes) in eager_images {
            heap.retain_resident(start, bytes);
        }
        heap.retain_resident(stack_base - 0x2000, stack_size + 0x2000);
        heap.retain_resident(THUNK_REGION_BASE, thunk_size);

        // 4b. Publish the Windows CE process entry arguments.
        //
        // Unlike desktop Win32 — where the loader jumps to a
        // parameterless entry thunk and the CRT calls
        // `GetCommandLine` itself — the Windows CE loader invokes the
        // EXE entry point *with the four WinMain arguments already in
        // r0-r3*:
        //
        //     WinMainCRTStartup(HINSTANCE hInstance, HINSTANCE hPrev,
        //                       LPWSTR lpCmdLine, int nCmdShow)
        //
        // (see cegcc / mingw32ce `src/mingw/crt3.c`, the CE flavour of
        // mingw's `crt1.c`). CE always hands over a valid pointer for
        // `lpCmdLine` — an empty `L""` when the app was launched
        // without arguments, never NULL.
        //
        // Leaving r0-r3 at zero makes every game whose entry point
        // forwards its arguments straight into `WinMain` crash on the
        // first `wcslen(lpCmdLine)` or `hInstance` resource lookup.
        // Sonic Unleashed does exactly that twelve API calls into its
        // startup, which is why its frame counter never left zero.
        let cmd_line_va = heap.alloc(4).unwrap_or(0);
        if cmd_line_va != 0 {
            cpu.write_mem(cmd_line_va, &[0u8; 4])?;
        }
        cpu.write_reg(ArmReg::R0, PROCESS_INSTANCE_HANDLE)?;
        cpu.write_reg(ArmReg::R1, 0)?;
        cpu.write_reg(ArmReg::R2, cmd_line_va)?;
        cpu.write_reg(ArmReg::R3, SW_SHOWNORMAL)?;

        // 5. Map the WinCE kernel trap region. Real WinCE kernels
        //    publish syscall entry points at fixed offsets inside
        //    `0xF000_0000+`. We don't know the exact callsites
        //    coredll routes through this range, so we fill the page
        //    with `bx lr` — any guest jump there returns harmlessly.
        cpu.map_region(KERNEL_TRAP_BASE, KERNEL_TRAP_SIZE, Prot::READ | Prot::EXEC)?;
        let mut trap_page = Vec::with_capacity(KERNEL_TRAP_SIZE as usize);
        let trap_stub = return_stub_bytes(cpu.arch());
        while trap_page.len() < KERNEL_TRAP_SIZE as usize {
            trap_page.extend_from_slice(&trap_stub);
        }
        cpu.write_mem(KERNEL_TRAP_BASE, &trap_page)?;
        // The CE CRT can invoke process termination directly instead of an IAT
        // import. This implicit process API call is decoded before callbacks.
        // Keep compatibility soft returns for the other existing trap hooks.
        for &trap_va in &[CE_TERMINATE_PROCESS_TRAP, 0xF000_F7FC, 0xF000_FFFC] {
            cpu.add_code_hook(trap_va)?;
        }
        if cpu.arch() == pocket_cpu::Arch::Arm && ce_runtime::native_api_sets_requested() {
            cpu.map_region(
                CE6_METHOD_BASE,
                CE6_FIRST_METHOD - CE6_METHOD_BASE,
                Prot::READ | Prot::EXEC,
            )?;
            cpu.add_code_hook_range(CE6_METHOD_BASE, CE6_FIRST_METHOD - 1)?;
        }
        // Install the dedicated process-exit trampoline. The page is
        // already filled with `bx lr`; the run loop checks for hits
        // on this exact address and treats them as a graceful
        // shutdown (== `ExitProcess(0)`). Setting the initial `LR`
        // to this address (below) is what teaches the entry point
        // to come back here when its top-level frame returns.
        cpu.add_code_hook(PROCESS_EXIT_TRAMPOLINE_VA)?;
        cpu.add_code_hook(dll_lifecycle::DLL_NOTIFICATION_RETURN_VA)?;

        // 6. Map the WinCE user-mode kernel data page. Pocket PC
        //    games and the MS C runtime read directly from this
        //    page (`KDataStruct` at `USER_KPAGE = 0xFFFF_C800`) to
        //    look up `lpvTls`, `ahSys[SH_CURTHREAD]`, and
        //    `ahSys[SH_CURPROC]`. Without this mapping any access
        //    crashes the game instantly with `READ_UNMAPPED`.
        cpu.map_region(
            USER_KDATA_PAGE_BASE,
            USER_KDATA_PAGE_SIZE,
            Prot::READ | Prot::WRITE,
        )?;
        let mut kdata_page = vec![0u8; USER_KDATA_PAGE_SIZE as usize];
        // The struct lives at offset 0x800 within the page.
        let struct_off = (USER_KDATA_STRUCT_VA - USER_KDATA_PAGE_BASE) as usize;
        // Field layout at the top of `KDataStruct`:
        //   +0x000  LPVOID lpvTls;          // per-thread TLS array
        //   +0x004  HANDLE ahSys[0];        // SH_WIN32 (unused here)
        //   +0x008  HANDLE ahSys[1];        // SH_CURTHREAD
        //   +0x00C  HANDLE ahSys[2];        // SH_CURPROC
        LittleEndian::write_u32(
            &mut kdata_page[struct_off..struct_off + 4],
            USER_KDATA_TLS_ARRAY_VA,
        );
        cpu.write_mem(USER_KDATA_PAGE_BASE, &kdata_page)?;

        let resources = std::mem::take(&mut image.resources);
        let img_base = image.image_base;
        let ce_function_table = image.ce_function_table(img_base);
        let img_size = image.size_of_image;
        let subsystem_version = image.subsystem_version;
        let img_entry = image.entry_va();
        let image_imports = image.imports.clone();
        // A game's satellite DLLs sit next to the EXE on a real device, so
        // the directory we loaded the EXE from is the natural search path
        // for `LoadLibraryW`. For a CAB/ZIP run that directory *is* the
        // extraction root, so this covers both cases.
        let module_search_dirs: Vec<PathBuf> = Path::new(&image.source_path)
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(|p| vec![p.to_path_buf()])
            .unwrap_or_default();
        for section in &mut image.sections {
            section.data = Vec::new();
        }
        let mut process = Process {
            image,
            executable_fingerprint: None,
            thunks,
            thunk_by_va,
            stack_top,
            stack_size,
            state: KernelState {
                com: Default::default(),
                console: Default::default(),
                device_settings: Default::default(),
                system_sounds: Default::default(),
                control_panel: None,
                timed_send: Default::default(),
                fibers: fibers::State {
                    default_stack_size: stack_size,
                    ..Default::default()
                },
                ce_runtime: Default::default(),
                ce_version: None,
                shell_registration: Default::default(),
                heap,
                vfs: vfs::Vfs::new(),
                internet: internet::State::default(),
                module_path: DEFAULT_MODULE_PATH.to_string(),
                process_launch_enabled: false,
                pending_process_launch: None,
                suspended_process_launch: None,
                scheduled_process_launches: Default::default(),
                command_line_cache: None,
                command_line: None,
                process_launch_results: HashMap::new(),
                child_processes: HashMap::new(),
                next_process_id: 1,
                process_exit_code: None,
                memory_division: None,
                main_thread: MainThreadState {
                    stack_region: Some((stack_base - 0x2000, stack_size + 0x2000)),
                    ..MainThreadState::default()
                },
                object_handles: handles::HandleTable::default(),
                crypto: Default::default(),
                cedb: Default::default(),
                mapped_views,
                msxml: Default::default(),
                random_seed: 0x1234_abcd,
                framebuffer: framebuffer::deferred::DeferredFramebuffer::default(),
                gdi: GdiState::new(),
                resources,
                image_base: img_base,
                image_size: img_size,
                image_entry: img_entry,
                dynamic_exports,
                image_imports,
                gles_local_ordinals: HashMap::new(),
                runtime_thunks: HashMap::new(),
                module_attach_frames: Vec::new(),
                static_module_roots: Vec::new(),
                disabled_dll_thread_notifications: std::collections::BTreeSet::new(),
                dll_notification_frame: None,
                next_module_handle: 0x1000_0001,
                modules: Vec::new(),
                next_module_base: MODULE_REGION_BASE,
                free_module_bases: Vec::new(),
                image_metadata: image_metadata::State {
                    high_resolution_aware,
                    process_version: (u32::from(subsystem_version.0) << 16)
                        | u32::from(subsystem_version.1),
                    ce_function_tables: ce_function_table
                        .map(|table| (img_base, table))
                        .into_iter()
                        .collect(),
                    ..Default::default()
                },
                module_search_dirs,
                fb_mapped: false,
                guest_fb_pitch: 0,
                direct_fb_frames: 0,
                pending_gapi_copy: false,
                gx_readback_scratch: Vec::new(),
                gx_previous_readback: Vec::new(),
                gx_layout_scratch: Vec::new(),
                gapi_column_major: false,
                mem_op_scratch: Vec::new(),
                mem_op_scratch_b: Vec::new(),
                bit_blt_src_scratch: Vec::new(),
                dib_sync_scratch: Vec::new(),
                dib_decode_scratch: Vec::new(),
                gx_last_pushed_counter: 0,
                local_document: None,
                gx_suspended: false,
                gx_input_open: false,
                all_keys: false,
                hardware_keyboard_disabled: false,
                gx_draw_active: false,
                gx_draw_thread: 0,
                gx_explicit_present: false,
                gx_guest_signature: None,
                gles_strings: HashMap::new(),
                synthetic_message_count: 0,
                synthetic_message_budget: 240,
                synthetic_peek_paint_yield: Default::default(),
                peek_idle_observed: false,
                wnd_proc: 0,
                window_class_procs: HashMap::new(),
                window_background: None,
                window_background_erase_pending: false,
                pending_create: None,
                find_handles: HashMap::new(),
                next_find_handle: 0,
                pending_startup: std::collections::VecDeque::new(),
                registry: crate::registry::Registry::with_device_defaults(),
                window_procs: HashMap::new(),
                previous_window_adapters: Default::default(),
                window_userdata: HashMap::new(),
                window_classes: HashMap::new(),
                window_titles: HashMap::new(),
                window_class_controls: HashMap::new(),
                control_class_prototypes: HashMap::new(),
                window_styles: HashMap::new(),
                window_parents: HashMap::new(),
                window_threads: HashMap::new(),
                window_input_contexts: HashMap::new(),
                input_contexts: std::collections::BTreeMap::new(),
                paint_regions: HashMap::new(),
                window_rects: HashMap::new(),
                window_dcs: HashMap::new(),
                window_visibility: HashMap::new(),
                window_user_data: 0,
                timers: HashMap::new(),
                synthetic_paint_next_ms: 0,
                synthetic_create_sent: false,
                synthetic_size_sent: false,
                create_frame: None,
                create_frame_hwnd: 0,
                create_frame_stack: Vec::new(),
                window_create_scratch: HashMap::new(),
                create_stage: CreateStage::Idle,
                dialog_frame: None,
                dialog_frame_hwnd: 0,
                active_window: 0,
                window_ids: HashMap::new(),
                serial_ports: HashMap::new(),
                scroll_info: HashMap::new(),
                window_extra: HashMap::new(),
                dialog_default_frames: Vec::new(),
                dialog_frame_stack: Vec::new(),
                parked_dialog_callbacks: HashMap::new(),
                window_destroy_frames: Vec::new(),
                control_notify_frames: Vec::new(),
                gesture_frames: Vec::new(),
                dialog_key_frames: Vec::new(),
                accelerator_frames: Vec::new(),
                shell_status: None,
                message_frames: Default::default(),
                notify_message_frames: Default::default(),
                status_bar: None,
                clipboard: clipboard::Clipboard::default(),
                window_aux: window_aux::WindowAux::default(),
                property_sheets: property_sheets::State::default(),
                controls: Default::default(),
                modal: None,
                shell_keyboard: shell_keyboard::ShellKeyboard::default(),
                message_box_spins: 0,
                outbound_sms: None,
                modal_dialog: None,
                pending_input: VecDeque::new(),
                stylus_stick: Default::default(),
                touch_steering: Default::default(),
                virtual_tilt_axes: None,
                accelerometer_to_arrows: false,
                gapi_keys_queried: false,
                pocketpc_version: None,
                pocketpc_processor: None,
                gapi_action_key: gapi::VK_A,
                pending_message: None,
                threads: Vec::new(),
                events: Default::default(),
                semaphores: Default::default(),
                mutexes: Default::default(),
                current_thread: 0,
                thread_last_errors: HashMap::new(),
                thread_proc_permissions: HashMap::new(),
                legacy_winsock: Default::default(),
                ipv4: Default::default(),
                local_streams: None,
                dock_link: Default::default(),
                notification_icons: HashMap::new(),
                winsock_last_errors: HashMap::new(),
                crt_new_handler: 0,
                crt_new_mode: 0,
                cpp_new_handler: 0,
                worker_schedule_cursor: 0,
                worker_round_seen: Vec::new(),
                worker_preempt_after_ms: 0,
                wait_deadlines: HashMap::new(),
                wait_retry_delay: None,
                guest_fpscr: std::collections::HashMap::new(),
                guest_nonvolatile_vfp: Default::default(),
                timer_period_requests: std::collections::BTreeMap::new(),
                critical_sections: HashMap::new(),
                pressed_keys: [false; 256],
                async_keys: Default::default(),
                held_keys: Vec::new(),
                key_repeat_next_ms: None,
                key_repeat_cursor: 0,
                should_stop: false,
                tls_slots_used: 0,
                tls_owner: 0,
                inline_kernel_ids: None,
                thread_tls: HashMap::new(),
                vector_iter_stack: Vec::new(),
                qsort_frames: HashMap::new(),
                strtok_pos: 0,
                security_cookie: 0,
                audio: AudioEngine::new(),
                wave_out_format: GuestFormat::default(),
                multimedia_timer_joins: Default::default(),
                multimedia_timers: Default::default(),
                wave_out: Default::default(),
                hss: Default::default(),
                gz_files: Default::default(),
                zlib_streams: Default::default(),
                crt_pushback: HashMap::new(),
                crt_stream_errors: Default::default(),
                crt_stream_eof: Default::default(),
                sdl: Default::default(),
                posted_messages: Default::default(),
                msg_queues: HashMap::new(),
                next_msg_queue_handle: 0xDEAD_E500,
                registry_notifications: Default::default(),
                power_notifications: Default::default(),
                device_notification_queues: Default::default(),
                next_device_notification: 0xda80_0000,
                battery_alerts: Default::default(),
                menus: HashMap::new(),
                menu_items: HashMap::new(),
                window_menus: HashMap::new(),
                next_menu_handle: 0xDEAD_2000,
                sub_menus: HashMap::new(),
            },
        };
        // Seed SH_CURTHREAD and SH_CURPROC through the same path used on
        // thread switches, including before the first guest instruction.
        process.state.sync_thread_tls(cpu)?;
        process
            .state
            .object_handles
            .set_process_version(process.state.image_metadata.process_version)
            .map_err(KernelError::Dispatch)?;
        Ok(process)
    }

    /// Look up the thunk by its hook address.
    pub fn find_thunk(&self, va: u32) -> Option<&Thunk> {
        self.thunk_by_va.get(&va).and_then(|i| self.thunks.get(*i))
    }

    /// Split-borrow helper used by [`run_main_loop_with_hook`]: returns
    /// the [`Thunk`] for `va` together with `&mut state`, in a single
    /// call so the borrow checker can see both fields are disjoint.
    /// Avoids the per-call `Thunk::clone()` that would otherwise be
    /// needed to release the immutable borrow on `self.thunks` before
    /// taking a mutable borrow on `self.state`.
    pub fn find_thunk_and_state(&mut self, va: u32) -> Option<(&Thunk, &mut KernelState)> {
        let idx = *self.thunk_by_va.get(&va)?;
        let thunk = self.thunks.get(idx)?;
        Some((thunk, &mut self.state))
    }

    /// Group import symbols by DLL — useful for printing a summary.
    pub fn imports_by_dll(&self) -> IndexMap<String, Vec<&ImportSymbol>> {
        let mut by_dll: IndexMap<String, Vec<&ImportSymbol>> = IndexMap::new();
        for imp in &self.image.imports {
            by_dll
                .entry(imp.dll.to_ascii_lowercase())
                .or_default()
                .push(imp);
        }
        by_dll
    }
}

/// Returned from a [`FrameHook`] to indicate whether emulation
/// should continue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameAction {
    Continue,
    /// Keep running a background process while giving foreground work a turn.
    ContinueInBackground,
    Stop,
}

/// Guest continuation between dispatch slices. The CPU's native PC can
/// still refer to the import that just returned.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct ResumePoint {
    pub main_entry: u32,
    pub pc: u32,
}

/// Callback that observes the framebuffer between dispatch slices.
/// Used by the host-side frontend to display the rendered frame and
/// pump window events.
///
/// The hook receives `&mut KernelState` so it can also push
/// [`InputEvent`]s onto [`KernelState::pending_input`] in response
/// to host UI input — that's how a desktop GUI forwards a tap on the
/// emulated screen into a `WM_LBUTTONDOWN` for the guest.
pub trait FrameHook {
    /// Called between dispatcher slices. The hook receives the
    /// kernel state and returns whether emulation should keep
    /// running.
    fn on_frame(&mut self, state: &mut KernelState) -> FrameAction;

    /// An opt-in checkpoint acquires the device execution gate only when
    /// requested, leaving the ordinary frame and input path unchanged.
    fn checkpoint_requested(&mut self) -> bool {
        false
    }

    /// Coordinated device capture parks peers before acquiring resource locks.
    /// Waiting for peers while holding this gate would deadlock their API exits.
    fn checkpoint_requires_execution_gate(&self) -> bool {
        true
    }

    fn on_checkpoint(&mut self, _cpu: &mut dyn Cpu, _process: &mut Process, _point: ResumePoint) {}
}

impl<F: FnMut(&mut KernelState) -> FrameAction> FrameHook for F {
    fn on_frame(&mut self, state: &mut KernelState) -> FrameAction {
        self(state)
    }
}

/// Whether the selected emulated display uses physical columns rather than scanlines.
pub fn gapi_uses_columns(state: &KernelState) -> bool {
    state.gapi_column_major && state.framebuffer.bpp == 16
}

/// Convert physical columns (positive X, negative Y) to/from host scanlines.
pub fn gapi_copy_columns(width: usize, height: usize, src: &[u8], dst: &mut [u8], to_guest: bool) {
    for x in 0..width {
        for y in 0..height {
            let linear = (y * width + x) * 2;
            let column = (x * height + height - 1 - y) * 2;
            let (from, to) = if to_guest {
                (linear, column)
            } else {
                (column, linear)
            };
            dst[to..to + 2].copy_from_slice(&src[from..from + 2]);
        }
    }
}

fn sync_guest_framebuffer(cpu: &mut dyn Cpu, state: &mut KernelState) {
    // Internal polling is not a guest read. Leave untouched GPU pixels deferred.
    if cpu.deferred_memory_pending(SYNTHETIC_FRAMEBUFFER_BASE) {
        state.pending_gapi_copy = false;
        return;
    }
    if !state.fb_mapped
        || state.gx_suspended
        || state.gx_draw_active
        || !state.framebuffer.directdraw.primary_locks.is_empty()
    {
        return;
    }
    let host_changed = state.framebuffer.frame_counter != state.gx_last_pushed_counter;
    if host_changed
        && (state.gx_explicit_present
            || state.framebuffer.gpu_source().is_some()
            || state.gx_readback_scratch.is_empty())
    {
        return;
    }
    // A window repaint can advance the host revision while a game keeps
    // writing through a raw display pointer. Publish only fresh guest bytes.
    std::mem::swap(
        &mut state.gx_readback_scratch,
        &mut state.gx_previous_readback,
    );
    let pitch = state.guest_fb_pitch.max(state.framebuffer.stride_bytes()) as usize;
    let row_bytes = state.framebuffer.stride_bytes() as usize;
    let len = state.framebuffer.byte_size() as usize;
    if state.gx_readback_scratch.len() != len {
        state.gx_readback_scratch.resize(len, 0);
    }
    if gapi_uses_columns(state) {
        state.gx_layout_scratch.resize(len, 0);
        if let Err(error) =
            cpu.read_mem_into(SYNTHETIC_FRAMEBUFFER_BASE, &mut state.gx_layout_scratch)
        {
            log::warn!("unable to read column-major GAPI framebuffer: {error}");
            std::mem::swap(
                &mut state.gx_readback_scratch,
                &mut state.gx_previous_readback,
            );
            return;
        }
        gapi_copy_columns(
            state.framebuffer.width as usize,
            state.framebuffer.height as usize,
            &state.gx_layout_scratch,
            &mut state.gx_readback_scratch,
            false,
        );
    } else if pitch == row_bytes {
        if let Err(error) =
            cpu.read_mem_into(SYNTHETIC_FRAMEBUFFER_BASE, &mut state.gx_readback_scratch)
        {
            log::warn!("unable to read the GAPI framebuffer: {error}");
            std::mem::swap(
                &mut state.gx_readback_scratch,
                &mut state.gx_previous_readback,
            );
            return;
        }
    } else {
        for row in 0..state.framebuffer.height as usize {
            let src = SYNTHETIC_FRAMEBUFFER_BASE + (row * pitch) as u32;
            let dst = row * row_bytes;
            if let Err(error) =
                cpu.read_mem_into(src, &mut state.gx_readback_scratch[dst..dst + row_bytes])
            {
                log::warn!("unable to read the GAPI framebuffer row: {error}");
                std::mem::swap(
                    &mut state.gx_readback_scratch,
                    &mut state.gx_previous_readback,
                );
                return;
            }
        }
    }
    if host_changed && state.gx_readback_scratch == state.gx_previous_readback {
        if std::mem::take(&mut state.pending_gapi_copy) {
            // Known HLE copies already updated the CPU image in API order.
            // Publish that image, including any later GDI drawing, without
            // replaying unchanged guest storage over the newer host pixels.
            if let Ok(frame) = state.framebuffer.cpu_mut() {
                frame.mark_dirty();
                if frame.pixels == state.gx_readback_scratch {
                    state.gx_last_pushed_counter = frame.frame_counter;
                }
            }
        }
        return;
    }
    let frame = match state.framebuffer.cpu() {
        Ok(frame) => frame,
        Err(error) => {
            log::error!("GAPI synchronization could not access GPU pixels: {error}");
            std::mem::swap(
                &mut state.gx_readback_scratch,
                &mut state.gx_previous_readback,
            );
            return;
        }
    };
    let pending_copy = state.pending_gapi_copy;
    state.pending_gapi_copy = false;
    if state.gx_readback_scratch != frame.pixels || pending_copy {
        // The image is resident, so this second access cannot invoke a reader.
        if let Ok(frame) = state.framebuffer.cpu_mut() {
            frame.pixels.copy_from_slice(&state.gx_readback_scratch);
            frame.mark_dirty();
            state.gx_last_pushed_counter = frame.frame_counter;
        }
    }
}

/// Drive emulated execution in a loop, dispatching each thunk hit
/// through `dispatcher` until a [`DispatchOutcome::Halt`] is returned
/// or the configured instruction budget is exhausted.
pub fn run_main_loop(
    cpu: &mut dyn Cpu,
    process: &mut Process,
    dispatcher: &mut dyn Dispatcher,
    instruction_budget_per_slice: u64,
    max_slices: u64,
) -> Result<(), KernelError> {
    run_main_loop_with_hook(
        cpu,
        process,
        dispatcher,
        instruction_budget_per_slice,
        max_slices,
        None,
    )
}

/// Same as [`run_main_loop`], but also calls `frame_hook` between
/// each slice so the host-side window can repaint and pump events.
pub fn image_uses_thumb_entry(cpu: &mut dyn Cpu, image: &LoadedImage) -> Result<bool, KernelError> {
    if image.machine == machine::MIPS_R3000 || image.machine == machine::MIPS_R4000 {
        return Ok(false);
    }
    if image.machine != machine::THUMB && image.machine != machine::ARMNT {
        return Ok(false);
    }
    if let Some(thumb) = image.ce_pdata_entry_uses_thumb() {
        return Ok(thumb);
    }
    let entry = image.entry_va() & !1;
    let bytes = cpu.read_mem(entry, 4)?;
    let word = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let arm_prologue = (word & 0x0fff_0000) == 0x01a0_0000
        || (word & 0x0fff_0000) == 0x092d_0000
        || (word & 0x0fff_0000) == 0x08bd_0000
        || (word & 0x0e00_0000) == 0x0a00_0000
        // Thumb-tagged CE DLLs can expose an ARM DllMain attach stub:
        // str lr,[sp,#-4]!; cmp r1,#DLL_PROCESS_ATTACH. Require both
        // instructions so an ordinary Thumb entry is not reclassified.
        || (image.machine == machine::THUMB
            && word == 0xe52d_e004
            && cpu.read_u32_le(entry + 4)? == 0xe351_0001)
        // GTShell's supplied PMS DLLs declare IMAGE_FILE_MACHINE_THUMB,
        // but DllMain is an ARM `mov r0, #constant; bx lr` leaf. Check
        // both instructions: treating an arbitrary Thumb pair as ARM
        // would break genuine Thumb entry points.
        || (image.machine == machine::THUMB
            && (word & 0xffff_f000) == 0xe3a0_0000
            && cpu.read_u32_le(entry + 4)? == 0xe12f_ff1e);
    if arm_prologue {
        log::debug!("entry bytes look like ARM code; loading image in ARM mode");
    }
    Ok(!arm_prologue)
}

pub fn run_main_loop_with_hook(
    cpu: &mut dyn Cpu,
    process: &mut Process,
    dispatcher: &mut dyn Dispatcher,
    instruction_budget_per_slice: u64,
    max_slices: u64,
    frame_hook: Option<&mut dyn FrameHook>,
) -> Result<(), KernelError> {
    let thumb_mode = image_uses_thumb_entry(cpu, &process.image)?;
    let entry = process.image.entry_va() & !1;
    let mut pc = if thumb_mode { entry | 1 } else { entry };
    log::info!(
        "entering emulated main: entry=0x{:08x}, stack_top=0x{:08x}",
        pc,
        process.stack_top
    );
    let main_entry = pc;
    if cpu.arch() == pocket_cpu::Arch::Arm {
        if matches!(process.state.ce_version, Some((4, _, _)))
            && ce_runtime::native_api_sets_requested()
        {
            cpu.add_code_hook_range(CE4_NATIVE_TRAPS_START, CE4_NATIVE_TRAPS_END - 1)?;
        }
        process.state.sync_thread_tls(cpu)?;
        if let Some(entry) = dispatcher.attach_static_imports(cpu, &mut process.state)? {
            pc = entry;
        }
    }
    resume_main_loop(
        cpu,
        process,
        dispatcher,
        instruction_budget_per_slice,
        max_slices,
        frame_hook,
        ResumePoint { main_entry, pc },
    )
}

/// Resume after rebuilding the CPU, kernel, and emulated devices. Startup
/// notification callbacks have already run and must not be delivered again.
pub fn resume_main_loop(
    cpu: &mut dyn Cpu,
    process: &mut Process,
    dispatcher: &mut dyn Dispatcher,
    instruction_budget_per_slice: u64,
    max_slices: u64,
    mut frame_hook: Option<&mut dyn FrameHook>,
    point: ResumePoint,
) -> Result<(), KernelError> {
    let ResumePoint { main_entry, mut pc } = point;
    let legacy_shell = cpu.arch() == pocket_cpu::Arch::Arm
        && matches!(process.state.ce_version, Some((2, 11, _) | (3, _, _)));
    if legacy_shell {
        cpu.add_code_hook(CE_LEGACY_SHELL_TRAP)?;
    }
    let mut slice = 0u64;
    // Millisecond value already sitting in the tick page; see
    // [`native_thunks::refresh_tick_page`].
    let mut tick_written: Option<u32> = None;
    // Wall-clock gate for the presentation block; see
    // [`PRESENT_POLL_INTERVAL`]. `None` means "never presented", which
    // forces the first slice through so a game that paints once and
    // then idles still shows up.
    let mut last_present: Option<Instant> = None;
    let mut last_presented_frame = process.state.framebuffer.frame_counter;
    // Last time the guest announced a frame itself, and the counter
    // that told us; see [`PRESENT_POLL_BACKOFF`].
    let mut last_direct_frames = process.state.direct_fb_frames;
    let mut last_direct_present: Option<Instant> = None;
    let mut last_frontend_poll: Option<Instant> = None;
    // Opt-in diagnostics for CoPilot's otherwise silent early termination.
    // Leave ordinary PocketHLE sessions and their logs unchanged.
    let process_gate = process.state.object_handles.execution_gate();
    loop {
        if max_slices != 0 && slice >= max_slices {
            break;
        }
        slice = slice.saturating_add(1);
        {
            let _guard = process_gate.lock().unwrap_or_else(|e| e.into_inner());
            if process.state.apply_process_controls(cpu, &mut pc)? {
                return Ok(());
            }
        }
        if (process.state.object_handles.services.suspended_generation() != 0
            || process.state.ce_runtime.suspend_observation.is_some())
            && process.state.poll_ce_suspend_input()?
        {
            let now = Instant::now();
            if last_frontend_poll.is_none_or(|t| now.duration_since(t) >= FRONTEND_POLL_INTERVAL) {
                last_frontend_poll = Some(now);
                if let Some(hook) = frame_hook.as_deref_mut() {
                    let frontend_started = Instant::now();
                    if process.state.poll_host_input(hook) == FrameAction::Stop {
                        return Ok(());
                    }
                    if !process.state.should_stop && hook.checkpoint_requested() {
                        let _gate = hook
                            .checkpoint_requires_execution_gate()
                            .then(|| process_gate.lock().unwrap_or_else(|e| e.into_inner()));
                        hook.on_checkpoint(cpu, process, ResumePoint { main_entry, pc });
                    }
                    process.state.exclude_frontend_time(frontend_started);
                }
            }
            if process.state.should_stop {
                return Ok(());
            }
            if process.state.poll_ce_suspend_input()? {
                std::thread::sleep(Duration::from_millis(1));
                continue;
            }
        }
        // Switch TLS before any guest code, including DllMain notifications.
        process.state.sync_thread_tls(cpu)?;
        // PC=0 (or any address in the unmapped null page) means
        // the guest jumped through a null function pointer or popped
        // a poisoned LR off the stack. Without an explicit halt,
        // unicorn's `emu_start` typically returns `Ok(0 instructions)`
        // and we'd spin forever. Surface it as a real crash with the
        // CPU dump.
        if pc == PROCESS_EXIT_TRAMPOLINE_VA {
            let _guard = process_gate.lock().unwrap_or_else(|e| e.into_inner());
            let code = cpu.read_reg(ArmReg::R0).unwrap_or(0);
            if let Some(entry) = process.state.begin_dll_notifications(
                cpu,
                0,
                dll_lifecycle::DllContinuation::ExitProcess(code),
            )? {
                pc = entry;
            } else {
                process.state.finish_dll_process_exit(cpu, code)?;
                return Ok(());
            }
        }
        if let Some(index) = process.state.current_thread.checked_sub(1) {
            if !process.state.threads[index].dll_thread_attach_delivered {
                process.state.threads[index].dll_thread_attach_delivered = true;
                if let Some(entry) = process.state.begin_dll_notifications(
                    cpu,
                    2,
                    dll_lifecycle::DllContinuation::Resume(pc),
                )? {
                    pc = entry;
                }
            }
        }
        if pc < 0x1000 {
            log::error!(
                "guest jumped to NULL/low address pc=0x{pc:08x}\n{regs}",
                regs = dump_regs(cpu),
            );
            return Err(KernelError::Loader(format!(
                "guest jumped to unmapped address 0x{pc:08x}"
            )));
        }
        // Unicorn stops with its PC parked on the hook that fired. The
        // continuation address is kept separately in `pc`, so restore it
        // explicitly before each new slice; otherwise a return from one
        // API thunk re-enters that same thunk forever.
        framebuffer::gapi_memory::before_resume(cpu, &mut process.state)?;
        cpu.write_reg(ArmReg::Pc, pc)?;
        // Refresh the host-managed tick page so the native
        // `GetTickCount` thunk's plain `LDR` returns a fresh
        // millisecond count for any guest call inside this slice. Timed-out
        // API-free slices reach this refresh as well.
        // `tick_written` lets it skip the guest write when the
        // millisecond has not turned over yet, which is the common
        // case at ~280 slices per millisecond.
        native_thunks::refresh_tick_page(cpu, &mut tick_written);
        // Native GetTickCount reads the tick page without trapping. Hit & Myth
        // (May 2005) spins on it at the Texas splash before audio starts: without
        // preemption this loop can neither refresh time nor service Exit/input.
        // Bound every slice by host time, retaining the shorter audio quantum
        // and Unicorn's translation-block chaining (no instruction counter).
        let audio_worker_pending = !process.state.wave_out.live_loops.is_empty()
            && process
                .state
                .threads
                .iter()
                .any(|thread| thread.started && !thread.finished && thread.suspend_count == 0);
        cpu.set_slice_timeout_us(if audio_worker_pending { 5_000 } else { 20_000 })?;
        let stop = if pc == THREAD_SCHEDULER_IDLE_VA {
            Ok(StopReason::Hook(pc))
        } else {
            // Shared file views expose aliased host pages to guest instructions.
            // With only private CPU mappings, serialize the WinCE API boundaries
            // but let separate guests execute their instruction slices in parallel.
            let _guard = (!process.state.mapped_views.is_empty())
                .then(|| process_gate.lock().unwrap_or_else(|e| e.into_inner()));
            cpu.run_until_hook(pc, instruction_budget_per_slice)
        };
        let stop = match stop {
            // CE's ARM debugger trap is undefined to Unicorn. Decode it at
            // the fault so code written after image mapping works too.
            // Older snapshots can still carry an explicit hook at this PC.
            Err(CpuError::InvalidInstruction(addr)) | Ok(StopReason::Hook(addr))
                if cpu.arch() == Arch::Arm
                    && addr.is_multiple_of(4)
                    && cpu.read_u32_le(addr).ok() == Some(WINCE_BREAKPOINT)
                    && cpu.read_reg(ArmReg::Cpsr)? & (1 << 5) == 0 =>
            {
                pc = addr.wrapping_add(4);
                cpu.write_reg(ArmReg::Pc, pc)?;
                log::debug!("WinCE debugger breakpoint treated as a no-op at 0x{addr:08x}");
                continue;
            }
            Ok(s) => s,
            Err(e) => {
                if let Some(fallback) = native_thunks::char_next_read_fallback(process, cpu, &e) {
                    pc = fallback;
                    continue;
                }
                if let CpuError::GuestAccess {
                    address, access, ..
                } = &e
                {
                    if matches!(access, pocket_cpu::GuestAccess::Execute) {
                        if let Some(target) =
                            native_thunks::window_callback(process, cpu, *address)?
                        {
                            pc = target;
                            continue;
                        }
                    }
                    if process.state.ce_runtime.exception_filter != 0
                        || process.state.ce_runtime.exception_handler != 0
                        || !process.state.image_metadata.ce_function_tables.is_empty()
                    {
                        let _guard = process_gate.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(target) = dispatcher.handle_guest_access(
                            cpu,
                            &mut process.state,
                            *address,
                            *access,
                        )? {
                            pc = target;
                            continue;
                        }
                    }
                }
                let pc_now = cpu.read_reg(ArmReg::Pc).unwrap_or(pc);
                let sp_now = cpu.read_reg(ArmReg::Sp).unwrap_or(0);
                let image_base = process.image.image_base;
                let image_end = image_base.saturating_add(process.image.size_of_image);
                log::error!(
                        "cpu crashed: {e}\n  last requested pc=0x{pc:08x}, current pc=0x{pc_now:08x}\n{regs}{mem}{stack}",
                        regs = dump_regs(cpu),
                        mem = dump_mem_around(cpu, pc_now, 16),
                        stack = dump_stack_code_addrs(cpu, sp_now, 64, image_base, image_end),
                    );
                // Report ownership at the fault, without reading the pointed-to
                // bytes or changing permissions. Colors E3's Android strcmp
                // fault needs reserve/commit metadata to distinguish a stale
                // arena pointer from a CPU protection-tracking error.
                for (label, reg) in [("R0", ArmReg::R0), ("R1", ArmReg::R1)] {
                    let address = cpu.read_reg(reg).unwrap_or(0);
                    if let Some((base, size, committed)) = process.state.heap.virtual_block(address)
                    {
                        log::error!(
                            "{label} memory: addr=0x{address:08x}, virtual reservation=0x{base:08x}+0x{size:x}, page_committed={}, committed_pages={}",
                            committed.contains(&(address / 4096)), committed.len()
                        );
                    } else if let Some((&base, allocation)) =
                        process.state.heap.live.iter().find(|&(base, allocation)| {
                            address >= *base
                                && address
                                    .checked_sub(*base)
                                    .is_some_and(|offset| offset < allocation.size)
                        })
                    {
                        let size = allocation.size;
                        log::error!("{label} memory: addr=0x{address:08x}, live heap allocation=0x{base:08x}+0x{size:x}");
                    } else {
                        log::error!("{label} memory: addr=0x{address:08x}, no matching tracked heap allocation or virtual reservation");
                    }
                }
                return Err(e.into());
            }
        };
        {
            let _guard = process_gate.lock().unwrap_or_else(|e| e.into_inner());
            let mut boundary_pc = cpu.read_reg(ArmReg::Pc)?;
            let old_thread = process.state.current_thread;
            let old_boundary_pc = boundary_pc;
            if process
                .state
                .apply_process_controls(cpu, &mut boundary_pc)?
            {
                return Ok(());
            }
            if boundary_pc != old_boundary_pc || old_thread != process.state.current_thread {
                pc = boundary_pc;
                // A remote request parked/killed the owner before dispatching its call.
                continue;
            }
            match stop {
                StopReason::InstructionLimit => {
                    pc = cpu.read_reg(ArmReg::Pc)?;
                    // Unicorn reports an aligned PC when preempted. Its next
                    // emu_start needs the Thumb tag to resume in that state.
                    if cpu.arch() == pocket_cpu::Arch::Arm {
                        pc = (pc & !1) | ((cpu.read_reg(ArmReg::Cpsr)? >> 5) & 1);
                    }
                    if let Some(worker_pc) =
                        dispatcher.schedule_cpu_slice(cpu, &mut process.state)?
                    {
                        pc = worker_pc;
                    }
                    log::trace!("instruction slice exhausted; resuming at 0x{pc:08x}");
                    // Budget exhaustion is a normal slice boundary too. Do not
                    // bypass the throttled host input/presentation/stop hook.
                    // Native thunks and CPU-only loops may never dispatch an API.
                }
                StopReason::Hook(addr) => {
                    let method_call = match process.state.ce_version {
                        Some((6, _, _)) => {
                            decode_ce_method(addr, CE6_METHOD_BASE, CE6_FIRST_METHOD)
                        }
                        Some((4, _, _))
                            if (CE4_NATIVE_TRAPS_START..CE4_NATIVE_TRAPS_END).contains(&addr) =>
                        {
                            decode_ce_method(addr, KERNEL_TRAP_BASE, CE_FIRST_METHOD)
                        }
                        _ => None,
                    };
                    if let Some((id, method)) = method_call {
                        let handles = &process.state.object_handles;
                        let object = handles.local_api_object_entry(
                            cpu.read_reg(ArmReg::R0)?,
                            Some(id),
                            method as usize,
                        );
                        let registration = object
                            .ok()
                            .flatten()
                            .map(|(entry, handler, data)| (entry, handler, Some(data)))
                            .or_else(|| {
                                handles
                                    .local_api_set_entry(id, method as usize)
                                    .ok()
                                    .flatten()
                                    .map(|(entry, handler)| (entry, handler, None))
                            });
                        // Legacy code also targets soft-return slots. Calls into
                        // these slots keep their original fallback unless a
                        // native service has claimed them.
                        let (entry, error_handler, data) = registration.unwrap_or_default();
                        let executable = |cpu: &dyn Cpu, target: u32| {
                            cpu.check_guest_access(target & !1, 2, Prot::EXEC).is_ok()
                        };
                        if let Some(entry) = entry.filter(|target| executable(cpu, *target)) {
                            log::trace!("CE API set {id:#x}, method {method:#x} -> {entry:#x}");
                            if let Some(data) = data {
                                cpu.write_reg(ArmReg::R0, data)?;
                            }
                            pc = entry;
                            continue;
                        } else if let Some(handler) =
                            error_handler.filter(|target| executable(cpu, *target))
                        {
                            cpu.write_reg(ArmReg::R0, method)?;
                            pc = handler;
                            continue;
                        } else if registration.is_some()
                            || matches!(process.state.ce_version, Some((6, _, _)))
                        {
                            log::warn!("Unavailable CE API set {id:#x}, method {method:#x}");
                            process.state.set_last_error(120);
                            cpu.write_reg(ArmReg::R0, 120)?;
                            pc = cpu.read_reg(ArmReg::Lr)?;
                            continue;
                        }
                    }
                    if addr == CE_TERMINATE_PROCESS_TRAP {
                        let handle = cpu.read_reg(ArmReg::R0)?;
                        if handle == CE_CURRENT_PROCESS_HANDLE
                            || handle == FAKE_CURRENT_PROCESS_HANDLE
                            || process.state.object_handles.get(handle)
                                == Some(handles::HandleObject::CurrentProcess)
                        {
                            let code = cpu.read_reg(ArmReg::R1)?;
                            process.state.record_process_exit(code);
                            log::info!("WinCE implicit TerminateProcess -> exit code 0x{code:08x}");
                            return Ok(());
                        }
                        // This API is not a WndProc-return trampoline. Even failure
                        // must leave an in-flight message continuation untouched.
                        process.state.set_last_error(6);
                        cpu.write_reg(ArmReg::R0, 0)?;
                        pc = cpu.read_reg(ArmReg::Lr)?;
                        continue;
                    }
                    // The synthetic process-exit trampoline is reached
                    // when the guest entry point's top-level frame
                    // returns and pops the seeded `LR` value into `PC`.
                    // Treat it as a clean shutdown — equivalent to the
                    // game calling `ExitProcess(0)` itself. Without this,
                    // every Pocket PC game looks like it crashes
                    // (pc=0x00000000) at the very end of execution.
                    if addr == PROCESS_EXIT_TRAMPOLINE_VA {
                        pc = addr;
                        continue;
                    }
                    if addr == STATIC_DLL_ATTACH_RETURN_VA {
                        pc = dispatcher
                            .continue_static_attach(cpu, &mut process.state)?
                            .unwrap_or(main_entry);
                        continue;
                    }
                    if addr == dll_lifecycle::DLL_NOTIFICATION_RETURN_VA {
                        match process.state.next_dll_notification(cpu)? {
                            Some(next) => {
                                pc = next;
                                continue;
                            }
                            None => return Ok(()),
                        }
                    }
                    if addr == KERNEL_TRAP_BASE {
                        let owner = process.state.current_thread;
                        if let Some(frame) = process
                            .state
                            .take_message_return(owner, cpu.read_reg(ArmReg::Sp)?)
                        {
                            frame.restore(cpu)?;
                            pc = frame.lr;
                            continue;
                        }
                    }
                    if let Some(thread_index) = process
                        .state
                        .threads
                        .iter()
                        .position(|thread| thread.exit_va == addr && !thread.finished)
                    {
                        let exit_code = cpu.read_reg(ArmReg::R0)?;
                        if process.state.main_thread.exit_code.is_some()
                            && process
                                .state
                                .threads
                                .iter()
                                .enumerate()
                                .all(|(index, thread)| index == thread_index || thread.finished)
                        {
                            if let Some(entry) = process.state.begin_dll_notifications(
                                cpu,
                                0,
                                dll_lifecycle::DllContinuation::ExitProcess(exit_code),
                            )? {
                                pc = entry;
                                continue;
                            }
                            process.state.finish_dll_process_exit(cpu, exit_code)?;
                            return Ok(());
                        }
                        if !process.state.threads[thread_index].dll_thread_detach_delivered {
                            process.state.threads[thread_index].dll_thread_detach_delivered = true;
                            if let Some(entry) = process.state.begin_dll_notifications(
                                cpu,
                                3,
                                dll_lifecycle::DllContinuation::Resume(addr),
                            )? {
                                pc = entry;
                                continue;
                            }
                        }
                        process.state.main_thread.last_exit_code = Some(exit_code);
                        process.state.threads[thread_index].exit_code = Some(exit_code);
                        process.state.threads[thread_index].finished = true;
                        process.state.reclaim_finished_stacks(cpu)?;
                        process.state.message_frames.remove(&(thread_index + 1));
                        if process.state.main_thread.exit_code.is_some()
                            || process.state.main_thread.suspend_count != 0
                            || process.state.main_thread.saved_regs.is_some()
                        {
                            switch_thread_fp(
                                cpu,
                                &mut process.state.guest_fpscr,
                                &mut process.state.guest_nonvolatile_vfp,
                                thread_index + 1,
                                0,
                            )?;
                            process.state.switch_dialog_callbacks(0);
                            process.state.current_thread = 0;
                            pc = THREAD_SCHEDULER_IDLE_VA;
                            continue;
                        }
                        let thread = process.state.threads[thread_index].clone();
                        if thread.worker_saved {
                            cpu.write_reg(ArmReg::Cpsr, thread.saved_regs[16])?;
                            for (index, value) in thread.saved_regs.iter().enumerate() {
                                cpu.write_reg(
                                    match index {
                                        0 => ArmReg::R0,
                                        1 => ArmReg::R1,
                                        2 => ArmReg::R2,
                                        3 => ArmReg::R3,
                                        4 => ArmReg::R4,
                                        5 => ArmReg::R5,
                                        6 => ArmReg::R6,
                                        7 => ArmReg::R7,
                                        8 => ArmReg::R8,
                                        9 => ArmReg::R9,
                                        10 => ArmReg::R10,
                                        11 => ArmReg::R11,
                                        12 => ArmReg::R12,
                                        13 => ArmReg::Sp,
                                        14 => ArmReg::Lr,
                                        15 => ArmReg::Pc,
                                        _ => ArmReg::Cpsr,
                                    },
                                    *value,
                                )?;
                            }
                            cpu.write_reg(ArmReg::R0, thread.handle)?;
                            process.state.threads[thread_index].finished = true;
                            switch_thread_fp(
                                cpu,
                                &mut process.state.guest_fpscr,
                                &mut process.state.guest_nonvolatile_vfp,
                                process.state.current_thread,
                                0,
                            )?;
                            process.state.switch_dialog_callbacks(0);
                            process.state.current_thread = 0;
                            pc = thread.resume_pc;
                        } else {
                            let values = thread.saved_regs;
                            cpu.write_reg(ArmReg::Cpsr, values[16])?;
                            for (index, value) in values.iter().enumerate() {
                                cpu.write_reg(
                                    match index {
                                        0 => ArmReg::R0,
                                        1 => ArmReg::R1,
                                        2 => ArmReg::R2,
                                        3 => ArmReg::R3,
                                        4 => ArmReg::R4,
                                        5 => ArmReg::R5,
                                        6 => ArmReg::R6,
                                        7 => ArmReg::R7,
                                        8 => ArmReg::R8,
                                        9 => ArmReg::R9,
                                        10 => ArmReg::R10,
                                        11 => ArmReg::R11,
                                        12 => ArmReg::R12,
                                        13 => ArmReg::Sp,
                                        14 => ArmReg::Lr,
                                        15 => ArmReg::Pc,
                                        _ => ArmReg::Cpsr,
                                    },
                                    *value,
                                )?;
                            }
                            switch_thread_fp(
                                cpu,
                                &mut process.state.guest_fpscr,
                                &mut process.state.guest_nonvolatile_vfp,
                                process.state.current_thread,
                                0,
                            )?;
                            process.state.switch_dialog_callbacks(0);
                            process.state.current_thread = 0;
                            pc = thread.resume_pc;
                        }
                        log::debug!(
                            "guest thread {} returned; resuming main at 0x{:08x}",
                            thread_index,
                            pc
                        );
                        continue;
                    }

                    let runtime_thunk =
                        process
                            .state
                            .runtime_thunks
                            .get(&addr)
                            .cloned()
                            .or_else(|| {
                                (legacy_shell && addr == CE_LEGACY_SHELL_TRAP).then(|| Thunk {
                                    thunk_va: addr,
                                    iat_va: 0,
                                    dll: "coredll.dll".into(),
                                    binding: ImportBinding::Name(LEGACY_SHELL_OPEN_HANDLER.into()),
                                    friendly_name: None,
                                })
                            });
                    let outcome = if addr == THREAD_SCHEDULER_IDLE_VA {
                        dispatcher.schedule_idle(cpu, &mut process.state)?
                    } else {
                        match process.find_thunk_and_state(addr) {
                            Some((thunk, state)) => {
                                // Split borrow: `thunk` borrows
                                // `process.thunks` immutably and `state`
                                // borrows `process.state` mutably. No clone,
                                // and no per-call heap allocation — that
                                // matters because this branch fires on every
                                // single emulated WinCE API call.
                                let outcome = dispatcher.dispatch(cpu, thunk, state)?;
                                if matches!(outcome, DispatchOutcome::Halt)
                                    && log::log_enabled!(log::Level::Info)
                                {
                                    log::info!("dispatcher requested halt at {}", thunk.label());
                                }
                                outcome
                            }
                            None if runtime_thunk.is_some() => {
                                let thunk = runtime_thunk.as_ref().unwrap();
                                dispatcher.dispatch(cpu, thunk, &mut process.state)?
                            }
                            None => {
                                // A non-thunk code hook fired. The expected
                                // case is the WinCE kernel-trap region
                                // (0xF000_0000..) — every page there is
                                // pre-filled with `bx lr`, so a real device
                                // would just return straight to the caller.
                                // Treat it that way: log once at debug level
                                // and emulate `bx lr` ourselves (set PC to LR
                                // & ~1, continue). The `pc < 0x1000` guard
                                // at the top of the loop still catches the
                                // genuine "poisoned LR after ExitProcess"
                                // case where LR is 0.
                                if (KERNEL_TRAP_BASE
                                    ..KERNEL_TRAP_BASE.saturating_add(KERNEL_TRAP_SIZE))
                                    .contains(&addr)
                                {
                                    let owner = process.state.current_thread;
                                    if let Some(frame) = process
                                        .state
                                        .take_message_return(owner, cpu.read_reg(ArmReg::Sp)?)
                                    {
                                        frame.restore(cpu)?;
                                        pc = frame.lr;
                                        continue;
                                    }
                                    log::debug!(
                                    "kernel-trap soft-return at 0x{addr:08x} (R0=0x{r0:08x}, LR=0x{lr:08x})",
                                    r0 = cpu.read_reg(ArmReg::R0).unwrap_or(0),
                                    lr = cpu.read_reg(ArmReg::Lr).unwrap_or(0),
                                );
                                    let lr = cpu.read_reg(ArmReg::Lr)?;
                                    pc = lr;
                                    // Skip the frame-hook for this slice —
                                    // we did not actually advance the
                                    // emulator, just bounced through a trap.
                                    continue;
                                }
                                // Some other host-installed hook (e.g.
                                // `--watch` from the CLI). Dump CPU state
                                // and halt cleanly.
                                log::warn!(
                                    "watch hit at 0x{addr:08x}\n{regs}{mem}",
                                    regs = dump_regs(cpu),
                                    mem = dump_mem_around(cpu, addr, 64),
                                );
                                return Ok(());
                            }
                        }
                    };
                    match outcome {
                        DispatchOutcome::Halt => {
                            return Ok(());
                        }
                        DispatchOutcome::ReturnedR0(v) => {
                            cpu.write_return(v)?;
                            let lr = cpu.read_reg(ArmReg::Lr)?;
                            pc = lr;
                        }
                        DispatchOutcome::ReturnedR0R1(a, b) => {
                            cpu.write_return_pair(a, b)?;
                            let lr = cpu.read_reg(ArmReg::Lr)?;
                            pc = lr;
                        }
                        DispatchOutcome::Unimplemented => {
                            cpu.write_return(0)?;
                            let lr = cpu.read_reg(ArmReg::Lr)?;
                            pc = lr;
                        }
                        DispatchOutcome::JumpTo(target) => {
                            // Trampoline into a guest function — `target` is
                            // the new PC, the handler is responsible for
                            // setting LR / R0..R3 / SP appropriately.
                            pc = target;
                        }
                    }
                }
                StopReason::Requested | StopReason::OutOfBounds => return Ok(()),
            }
        } // Drop the shared API gate before frontend hooks or child startup.
          // An idle/suspended process must not sleep while owning the domain's
          // API gate: its parent needs that gate to issue ResumeThread/Terminate.
        if let Some(delay) = process.state.wait_retry_delay.take() {
            std::thread::sleep(delay);
        } else if pc == THREAD_SCHEDULER_IDLE_VA {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        if let Some(hook) = frame_hook.as_deref_mut() {
            // Present immediately when the guest has already announced
            // a new frame, otherwise only on the polling cadence — the
            // read-back that detects a software renderer's plain stores
            // is far too expensive to run once per API call.
            let counter = process.state.framebuffer.frame_counter;
            let now = Instant::now();
            // A guest-announced frame moves `frame_counter`, so this
            // block runs on the slice it happens and the lease is
            // always renewed from a fresh observation.
            if process.state.direct_fb_frames != last_direct_frames {
                last_direct_frames = process.state.direct_fb_frames;
                last_direct_present = Some(now);
            }
            let poll_interval = match last_direct_present {
                Some(then) if now.duration_since(then) < DIRECT_PRESENT_TRUST => {
                    PRESENT_POLL_BACKOFF
                }
                _ => PRESENT_POLL_INTERVAL,
            };
            let due = process.state.pending_process_launch.is_some()
                || counter != last_presented_frame
                || last_present.is_none_or(|then| now.duration_since(then) >= poll_interval);
            if due {
                last_present = Some(now);
                sync_guest_framebuffer(cpu, &mut process.state);
                process.state.composite_controls();
            }
            // The frontend also drains input and stop requests. Its polling
            // cadence must not inherit the expensive framebuffer readback
            // backoff, especially when a DirectDraw menu has static pixels.
            let input_due = last_frontend_poll
                .is_none_or(|then| now.duration_since(then) >= FRONTEND_POLL_INTERVAL);
            if due || input_due {
                last_frontend_poll = Some(now);
                process.state.sync_backlight();
                process.state.sync_power_notifications();
                dispatcher.finish_presentation(cpu, &mut process.state)?;
                let action = process.state.poll_host_input(hook);
                if !process.state.should_stop && hook.checkpoint_requested() {
                    let _guard = hook
                        .checkpoint_requires_execution_gate()
                        .then(|| process_gate.lock().unwrap_or_else(|e| e.into_inner()));
                    hook.on_checkpoint(cpu, process, ResumePoint { main_entry, pc });
                }
                last_presented_frame = process.state.framebuffer.frame_counter;
                match action {
                    FrameAction::Stop => {
                        log::info!("frame hook requested stop");
                        return Ok(());
                    }
                    FrameAction::ContinueInBackground if !process.state.should_stop => {
                        // The execution gate is released here. A busy background
                        // message pump must give other guests a chance to run.
                        std::thread::sleep(std::time::Duration::from_millis(1));
                    }
                    FrameAction::Continue | FrameAction::ContinueInBackground => {}
                }
                process.state.exclude_frontend_time(now);
            }
        }
        if process.state.should_stop {
            log::info!("frame hook flagged should_stop");
            return Ok(());
        }
    }
    if max_slices != 0 {
        let pc_now = cpu.read_reg(ArmReg::Pc).unwrap_or(0);
        log::warn!(
            "main loop hit max_slices={max_slices}; exiting at pc=0x{pc_now:08x}\n{regs}{mem}",
            regs = dump_regs(cpu),
            mem = dump_mem_around(cpu, pc_now, 16),
        );
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use pocket_cpu::stub::StubCpu;
    use pocket_pe::{LoadedImage, LoadedSection};

    #[derive(Debug)]
    struct RetainedTestImage {
        reads: std::sync::atomic::AtomicUsize,
        fail: std::sync::atomic::AtomicBool,
    }
    impl framebuffer::deferred::CpuPixelSource for RetainedTestImage {
        fn logical_size(&self) -> (u32, u32) {
            (3, 2)
        }
        fn native_size(&self) -> (u32, u32) {
            (3, 2)
        }
        fn materialize(&self) -> Result<framebuffer::deferred::MaterializedPixels, String> {
            self.reads
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if self.fail.load(std::sync::atomic::Ordering::Relaxed) {
                return Err("lost test context".into());
            }
            Ok(framebuffer::deferred::MaterializedPixels {
                logical_size: (3, 2),
                native_size: (3, 2),
                rgb565: vec![0, 0xf8, 0, 0xf8, 0, 0xf8, 0, 0xf8, 0, 0xf8, 0, 0xf8],
                native_rgba: None,
            })
        }
    }
    #[test]
    fn shell_navigation_follows_native_window_coverage_and_explicit_requests() {
        use shell_menu::TaskbarVisibility;
        let mut cpu = StubCpu::new();
        let mut process = Process::map_into(
            image_based_at(0x10000, 0x1000),
            &mut cpu,
            &|_, _| None,
            &NullDispatcher,
        )
        .unwrap();
        let state = &mut process.state;
        state.gapi_action_key = gapi::VK_RETURN;
        state.framebuffer.resize(240, 320);
        // Work-area queries retain their startup reservation, but a poll has
        // no native application strip to paint before CreateWindow.
        assert!(state.pocket_pc_taskbar_visible());
        let before = state.framebuffer.cpu().unwrap().pixels.clone();
        state.composite_controls();
        assert_eq!(state.framebuffer.cpu().unwrap().pixels, before);
        let hwnd = 0xdead0001;
        state.active_window = hwnd;
        state.window_styles.insert(hwnd, (0x10000000, 0));
        state.window_visibility.insert(hwnd, true);
        state.window_rects.insert(hwnd, (0, 0, 240, 320));
        assert!(!state.pocket_pc_taskbar_visible());
        state.gdi.shell_menus.taskbar_visibility = TaskbarVisibility::Shown;
        assert!(state.pocket_pc_taskbar_visible());
        state.gdi.shell_menus.taskbar_visibility = TaskbarVisibility::Hidden;
        assert!(!state.pocket_pc_taskbar_visible());
        state.gdi.shell_menus.taskbar_visibility = TaskbarVisibility::Automatic;
        state.window_rects.insert(hwnd, (0, 26, 240, 294));
        assert!(state.pocket_pc_taskbar_visible());
        state.window_rects.insert(hwnd, (0, 0, 240, 320));
        state.window_styles.insert(hwnd, (0x10c00000, 0));
        assert!(state.pocket_pc_taskbar_visible());
        state.window_styles.insert(hwnd, (0x10000000, 0));
        state.window_visibility.insert(hwnd, false);
        assert!(state.pocket_pc_taskbar_visible());
        state.ce_version = Some((4, 0, 0));
        assert!(!state.pocket_pc_taskbar_visible());
        state.gdi.shell_menus.taskbar_visibility = TaskbarVisibility::Shown;
        assert!(!state.pocket_pc_taskbar_visible());
    }

    #[test]
    fn staged_gapi_copies_publish_once_at_poll() {
        let mut cpu = StubCpu::new();
        let mut process = Process::map_into(
            image_based_at(0x10000, 0x1000),
            &mut cpu,
            &|_, _| None,
            &NullDispatcher,
        )
        .unwrap();
        let state = &mut process.state;
        state.framebuffer.resize(3, 2);
        state.fb_mapped = true;
        state.guest_fb_pitch = 6;
        state.gx_readback_scratch = vec![0; 12];
        state.gx_last_pushed_counter = state.framebuffer.frame_counter;
        cpu.map_region(SYNTHETIC_FRAMEBUFFER_BASE, 0x1000, Prot::READ | Prot::WRITE)
            .unwrap();
        cpu.write_mem(SYNTHETIC_FRAMEBUFFER_BASE, &[0x5a; 12])
            .unwrap();
        let before = state.framebuffer.frame_counter;
        state
            .framebuffer
            .cpu_mut()
            .unwrap()
            .pixels
            .copy_from_slice(&[0x5a; 12]);
        state.pending_gapi_copy = true;
        assert_eq!(state.framebuffer.frame_counter, before);
        sync_guest_framebuffer(&mut cpu, state);
        assert_eq!(state.framebuffer.frame_counter, before + 1);
        assert!(!state.pending_gapi_copy);
        assert_eq!(state.framebuffer.presentation_stats.completed(), 0);
        sync_guest_framebuffer(&mut cpu, state);
        assert_eq!(state.framebuffer.frame_counter, before + 1);
    }
    #[test]
    fn staged_gapi_copies_preserve_later_gdi_drawing() {
        let mut cpu = StubCpu::new();
        let mut process = Process::map_into(
            image_based_at(0x10000, 0x1000),
            &mut cpu,
            &|_, _| None,
            &NullDispatcher,
        )
        .unwrap();
        let state = &mut process.state;
        state.framebuffer.resize(3, 2);
        state.fb_mapped = true;
        state.guest_fb_pitch = 6;
        cpu.map_region(SYNTHETIC_FRAMEBUFFER_BASE, 0x1000, Prot::READ | Prot::WRITE)
            .unwrap();
        cpu.write_mem(SYNTHETIC_FRAMEBUFFER_BASE, &[0x5a; 12])
            .unwrap();
        state.gx_readback_scratch = vec![0x5a; 12];
        state.gx_last_pushed_counter = state.framebuffer.frame_counter;
        state
            .framebuffer
            .cpu_mut()
            .unwrap()
            .pixels
            .copy_from_slice(&[0x5a; 12]);
        state.pending_gapi_copy = true;
        // A real GDI operation follows the row copies, before the display poll.
        let frame = state.framebuffer.cpu_mut().unwrap();
        frame.pixels[..2].copy_from_slice(&[0x7f; 2]);
        frame.mark_dirty();
        let before = state.framebuffer.frame_counter;
        sync_guest_framebuffer(&mut cpu, state);
        assert_eq!(&state.framebuffer.cpu().unwrap().pixels[..2], &[0x7f; 2]);
        assert_eq!(&state.framebuffer.cpu().unwrap().pixels[2..], &[0x5a; 10]);
        assert_eq!(state.framebuffer.frame_counter, before + 1);
        assert!(!state.pending_gapi_copy);
        sync_guest_framebuffer(&mut cpu, state);
        assert_eq!(state.framebuffer.frame_counter, before + 1);
    }

    #[test]
    fn active_kernel_materializes_only_at_cpu_boundaries_and_keeps_gapi_coherent() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        let mut cpu = StubCpu::new();
        let mut process = Process::map_into(
            image_based_at(0x10000, 0x1000),
            &mut cpu,
            &|_, _| None,
            &NullDispatcher,
        )
        .unwrap();
        let k = &mut process.state;
        k.framebuffer.resize(3, 2);
        let source = std::sync::Arc::new(RetainedTestImage {
            reads: AtomicUsize::new(0),
            fail: AtomicBool::new(false),
        });
        k.framebuffer.publish_gpu(source.clone()).unwrap();
        let revision = k.framebuffer.frame_counter;
        assert_eq!(
            (
                k.framebuffer.width,
                k.framebuffer.height,
                k.framebuffer.stride_bytes()
            ),
            (3, 2, 6)
        );
        assert_eq!(source.reads.load(Ordering::Relaxed), 0);
        assert!(k.framebuffer.resident_cpu().is_none());
        let frame = k.presentation_framebuffer().unwrap();
        assert_eq!(&frame.pixels[..2], &[0, 0xf8]);
        drop(frame);
        assert_eq!(k.framebuffer.frame_counter, revision);
        assert!(k.framebuffer.gpu_source().is_some());
        assert_eq!(source.reads.load(Ordering::Relaxed), 1);
        k.fb_mapped = true;
        k.gx_last_pushed_counter = revision;
        cpu.map_region(SYNTHETIC_FRAMEBUFFER_BASE, 0x1000, Prot::READ | Prot::WRITE)
            .unwrap();
        cpu.write_mem(
            SYNTHETIC_FRAMEBUFFER_BASE,
            &[0x1f, 0, 0x1f, 0, 0x1f, 0, 0x1f, 0, 0x1f, 0, 0x1f, 0],
        )
        .unwrap();
        sync_guest_framebuffer(&mut cpu, k);
        assert_eq!(
            &k.framebuffer.resident_cpu().unwrap().pixels[..2],
            &[0x1f, 0]
        );
        assert!(k.framebuffer.gpu_source().is_none());
        assert_ne!(k.framebuffer.frame_counter, revision);
        assert_eq!(source.reads.load(Ordering::Relaxed), 1);
        k.framebuffer.publish_gpu(source.clone()).unwrap();
        source.fail.store(true, Ordering::Relaxed);
        let revision = k.framebuffer.frame_counter;
        assert!(k.presentation_framebuffer().is_err());
        assert!(k.framebuffer.resident_cpu().is_none());
        assert!(k.framebuffer.gpu_source().is_some());
        assert_eq!(k.framebuffer.frame_counter, revision);
        source.fail.store(false, Ordering::Relaxed);
        assert_eq!(
            &k.presentation_framebuffer().unwrap().pixels[..2],
            &[0, 0xf8]
        );
    }

    #[test]
    fn physical_columns_are_decoded_when_a_guest_retains_its_framebuffer_pointer() {
        let mut cpu = StubCpu::new();
        let mut process = Process::map_into(
            image_based_at(0x10000, 0x1000),
            &mut cpu,
            &|_, _| None,
            &NullDispatcher,
        )
        .unwrap();
        let k = &mut process.state;
        k.framebuffer.resize(3, 2);
        k.gapi_column_major = true;
        k.fb_mapped = true;
        k.gx_last_pushed_counter = k.framebuffer.frame_counter;
        cpu.map_region(SYNTHETIC_FRAMEBUFFER_BASE, 0x1000, Prot::READ | Prot::WRITE)
            .unwrap();
        cpu.write_mem(
            SYNTHETIC_FRAMEBUFFER_BASE,
            &[4, 0, 1, 0, 5, 0, 2, 0, 6, 0, 3, 0],
        )
        .unwrap();
        sync_guest_framebuffer(&mut cpu, k);
        assert_eq!(
            k.framebuffer.resident_cpu().unwrap().pixels,
            [1, 0, 2, 0, 3, 0, 4, 0, 5, 0, 6, 0]
        );
    }

    #[test]
    fn presentation_changes_keep_raw_framebuffer_polling_live() {
        let mut cpu = StubCpu::new();
        let mut process = Process::map_into(
            image_based_at(0x10000, 0x1000),
            &mut cpu,
            &|_, _| None,
            &NullDispatcher,
        )
        .unwrap();
        let k = &mut process.state;
        let bytes = (k.framebuffer.byte_size() + 0xfff) & !0xfff;
        cpu.map_region(SYNTHETIC_FRAMEBUFFER_BASE, bytes, Prot::READ | Prot::WRITE)
            .unwrap();
        k.fb_mapped = true;
        k.guest_fb_pitch = k.framebuffer.stride_bytes();
        k.gx_last_pushed_counter = k.framebuffer.frame_counter;
        let before = k.framebuffer.frame_counter;
        k.invalidate_presentation();
        assert_ne!(k.framebuffer.frame_counter, before);
        cpu.write_mem(SYNTHETIC_FRAMEBUFFER_BASE, &0xf800u16.to_le_bytes())
            .unwrap();
        sync_guest_framebuffer(&mut cpu, k);
        assert_eq!(
            &k.framebuffer.resident_cpu().unwrap().pixels[..2],
            &0xf800u16.to_le_bytes()
        );
        k.registry.set_value(
            r"HKCU\ControlPanel\Backlight",
            "OnLevel",
            registry::RegistryValue::Dword(21),
        );
        k.sync_backlight();
        cpu.write_mem(SYNTHETIC_FRAMEBUFFER_BASE, &0x001fu16.to_le_bytes())
            .unwrap();
        sync_guest_framebuffer(&mut cpu, k);
        assert_eq!(
            &k.framebuffer.resident_cpu().unwrap().pixels[..2],
            &0x001fu16.to_le_bytes()
        );
        // A real host/GDI draw still owns unsynchronized pixels. A rotation
        // must not allow stale guest memory to overwrite that drawing.
        let last_guest = k.gx_last_pushed_counter;
        k.framebuffer.fill(0x07e0);
        k.invalidate_presentation();
        assert_eq!(k.gx_last_pushed_counter, last_guest);
        sync_guest_framebuffer(&mut cpu, k);
        assert_eq!(
            &k.framebuffer.resident_cpu().unwrap().pixels[..2],
            &0x07e0u16.to_le_bytes()
        );
        // A subsequent raw guest write is fresh even while GDI owns the
        // last displayed image.
        cpu.write_mem(SYNTHETIC_FRAMEBUFFER_BASE, &0xf800u16.to_le_bytes())
            .unwrap();
        sync_guest_framebuffer(&mut cpu, k);
        assert_eq!(
            &k.framebuffer.resident_cpu().unwrap().pixels[..2],
            &0xf800u16.to_le_bytes()
        );
    }

    #[test]
    fn shell_popup_presentation_does_not_overwrite_game_pixels_when_toggled_closed() {
        let mut cpu = StubCpu::new();
        let mut process = Process::map_into(
            image_based_at(0x10000, 0x1000),
            &mut cpu,
            &|_, _| None,
            &NullDispatcher,
        )
        .unwrap();
        let k = &mut process.state;
        k.gapi_action_key = gapi::VK_RETURN;
        k.framebuffer.resize(240, 320);
        let (owner, bar) = (0xdead0001, 0xdead0b01);
        k.active_window = owner;
        k.window_styles.insert(owner, (0x10000000, 0));
        k.window_styles.insert(bar, (0x90000000, 0));
        k.window_visibility.insert(owner, true);
        k.window_visibility.insert(bar, true);
        k.gdi.shell_menus.bars.insert(
            bar,
            shell_menu::Bar {
                bounds: None,
                close_button: false,
                owner,
                menu: 10,
                sip: false,
                background: 0x8410,
            },
        );
        k.menu_items.insert(
            10,
            vec![MenuItem {
                id: 0,
                kind: 0x10,
                submenu: 11,
                text: "Game".encode_utf16().collect(),
                ..Default::default()
            }],
        );
        k.menu_items.insert(
            11,
            vec![MenuItem {
                id: 100,
                kind: 0,
                submenu: 0,
                text: "Start".encode_utf16().collect(),
                ..Default::default()
            }],
        );
        k.framebuffer.fill(0x07e0);
        k.composite_controls();
        let under = ((280 * 240 + 40) * 2) as usize;
        let green = 0x07e0u16.to_le_bytes();
        for _ in 0..2 {
            for ev in [
                InputEvent::PointerDown { x: 10, y: 306 },
                InputEvent::PointerUp { x: 10, y: 306 },
            ] {
                assert!(k
                    .gdi
                    .shell_menus
                    .input(
                        bar,
                        ev,
                        240,
                        320,
                        &k.menu_items,
                        &k.menus,
                        &k.gdi.shell_toolbars
                    )
                    .is_some());
            }
            assert_eq!(k.presentation_menu_handle(), Some(bar));
            k.composite_controls();
            assert_eq!(
                &k.framebuffer.resident_cpu().unwrap().pixels[under..under + 2],
                &green
            );
            let visible = k.presentation_framebuffer().unwrap();
            assert!(matches!(&visible, std::borrow::Cow::Owned(_)));
            assert_ne!(&visible.pixels[under..under + 2], &green);
            drop(visible);
            // A second press on the same title cancels its dropdown.
            for ev in [
                InputEvent::PointerDown { x: 10, y: 306 },
                InputEvent::PointerUp { x: 10, y: 306 },
            ] {
                assert_eq!(
                    k.gdi.shell_menus.input(
                        bar,
                        ev,
                        240,
                        320,
                        &k.menu_items,
                        &k.menus,
                        &k.gdi.shell_toolbars
                    ),
                    Some(shell_menu::Action::Consumed)
                );
            }
            assert_eq!(k.presentation_menu_handle(), None);
            k.composite_controls();
            let closed = k.presentation_framebuffer().unwrap();
            assert!(matches!(&closed, std::borrow::Cow::Borrowed(_)));
            assert_eq!(&closed.pixels[under..under + 2], &green);
        }
    }

    #[test]
    fn popup_dialog_covers_the_owners_command_bar_for_display_and_input() {
        let mut cpu = StubCpu::new();
        let mut process = Process::map_into(
            image_based_at(0x10000, 0x1000),
            &mut cpu,
            &|_, _| None,
            &NullDispatcher,
        )
        .unwrap();
        let k = &mut process.state;
        k.framebuffer.resize(320, 240);
        let (owner, dialog, bar) = (0xdead0001, 0xdead1001, 0xdead0b01);
        k.active_window = dialog;
        k.window_styles.insert(owner, (0x1000_0000, 0));
        k.window_styles.insert(dialog, (0x9000_0000, 0));
        k.window_visibility.insert(bar, true);
        k.window_parents.insert(dialog, owner);
        k.controls.add_panel(controls::DialogPanel {
            hwnd: dialog,
            x: 0,
            y: 30,
            w: 320,
            h: 240,
            visible: true,
            border: false,
            caption: None,
            caption_height: None,
            caption_command: None,
            caption_help: false,
            ok_pressed: false,
        });
        k.gdi.shell_menus.bars.insert(
            bar,
            shell_menu::Bar {
                owner,
                menu: 1,
                sip: false,
                background: 0xf800,
                bounds: Some([0, 0, 320, 26]),
                close_button: false,
            },
        );
        let press = InputEvent::PointerDown { x: 10, y: 10 };
        let pixel = ((10 * 320 + 10) * 2) as usize;
        let bar_color = 0xf800u16.to_le_bytes();
        assert_eq!(k.active_shell_bar(), Some(bar));
        assert_eq!(k.shell_bar_for_input(press), Some(bar));
        k.composite_controls();
        assert_eq!(
            &k.framebuffer.resident_cpu().unwrap().pixels[pixel..pixel + 2],
            &bar_color
        );

        k.controls.panel_mut(dialog).unwrap().y = 0;
        assert_eq!(k.active_shell_bar(), None);
        assert_eq!(k.shell_bar_for_input(press), None);
        k.composite_controls();
        assert_ne!(
            &k.framebuffer.resident_cpu().unwrap().pixels[pixel..pixel + 2],
            &bar_color
        );

        k.gdi.shell_menus.bars.get_mut(&bar).unwrap().owner = dialog;
        assert_eq!(k.active_shell_bar(), Some(bar));
        assert_eq!(k.shell_bar_for_input(press), Some(bar));

        // A modeless child panel can cover the command bar even when its
        // top-level parent remains the active window.
        let mut menu = k.gdi.shell_menus.bars.remove(&bar).unwrap();
        menu.owner = owner;
        let bar = k.controls.create(
            owner,
            controls::ControlClass::Toolbar,
            1,
            String::new(),
            0x5000_0000,
            0,
            0,
            320,
            26,
        );
        k.gdi.shell_menus.bars.insert(bar, menu);
        k.active_window = owner;
        k.window_styles.insert(dialog, (0x5000_0000, 0));
        k.controls.panel_mut(dialog).unwrap().w = 50;
        assert_eq!(k.active_shell_bar(), Some(bar));
        assert_eq!(k.shell_bar_for_input(press), None);
        assert_eq!(
            k.shell_bar_for_input(InputEvent::PointerDown { x: 100, y: 10 }),
            Some(bar)
        );
        k.composite_controls();
        let visible_pixel = ((10 * 320 + 100) * 2) as usize;
        let pixels = &k.framebuffer.resident_cpu().unwrap().pixels;
        assert_ne!(&pixels[pixel..pixel + 2], &bar_color);
        assert_eq!(&pixels[visible_pixel..visible_pixel + 2], &bar_color);
        k.controls.panel_mut(dialog).unwrap().w = 320;
        assert_eq!(k.active_shell_bar(), None);
        assert_eq!(k.shell_bar_for_input(press), None);
    }

    #[test]
    fn shell_bar_without_child_controls_is_composited_and_respects_visibility() {
        let mut cpu = StubCpu::new();
        let mut process = Process::map_into(
            image_based_at(0x10000, 0x1000),
            &mut cpu,
            &|_, _| None,
            &NullDispatcher,
        )
        .unwrap();
        let k = &mut process.state;
        let (owner, bar) = (0xdead0001, 0xdead0b01);
        assert_eq!(k.active_window, 0);
        k.window_styles.insert(owner, (0x10000000, 0));
        k.window_styles.insert(bar, (0x90000000, 0));
        k.window_visibility.insert(owner, true);
        k.window_visibility.insert(bar, true);
        k.gdi.shell_menus.bars.insert(
            bar,
            shell_menu::Bar {
                bounds: None,
                close_button: false,
                owner,
                menu: 0,
                sip: true,
                background: 0xf800,
            },
        );
        assert!(k.controls.is_empty());
        k.framebuffer.fill(0x07e0);
        let counter = k.framebuffer.frame_counter;
        k.composite_controls();
        let offset = ((k.framebuffer.height - 3) * k.framebuffer.width * 2) as usize;
        assert_eq!(
            &k.framebuffer.resident_cpu().unwrap().pixels[offset..offset + 2],
            &0xf800u16.to_le_bytes()
        );
        assert_eq!(
            &k.framebuffer.resident_cpu().unwrap().pixels[..2],
            &0x07e0u16.to_le_bytes()
        );
        assert_eq!(k.framebuffer.frame_counter, counter);
        k.window_visibility.insert(owner, false);
        assert_eq!(k.active_shell_bar(), None);
        k.window_visibility.insert(owner, true);
        k.active_window = 0xdead0002;
        assert_eq!(k.active_shell_bar(), None);
        k.active_window = owner;
        k.window_visibility.insert(bar, false);
        k.framebuffer.fill(0x001f);
        k.composite_controls();
        assert_eq!(
            &k.framebuffer.resident_cpu().unwrap().pixels[offset..offset + 2],
            &0x001fu16.to_le_bytes()
        );
    }

    #[test]
    fn gapi_draw_does_not_publish_partial_guest_pixels() {
        let mut cpu = StubCpu::new();
        let mut process = Process::map_into(
            image_based_at(0x10000, 0x1000),
            &mut cpu,
            &|_, _| None,
            &NullDispatcher,
        )
        .unwrap();
        let k = &mut process.state;
        cpu.map_region(
            SYNTHETIC_FRAMEBUFFER_BASE,
            (k.framebuffer.byte_size() + 0xfff) & !0xfff,
            Prot::READ | Prot::WRITE,
        )
        .unwrap();
        k.fb_mapped = true;
        k.guest_fb_pitch = k.framebuffer.stride_bytes();
        k.gx_last_pushed_counter = k.framebuffer.frame_counter;
        let before = k.framebuffer.resident_cpu().unwrap().pixels.clone();
        let counter = k.framebuffer.frame_counter;
        k.gx_draw_active = true;
        cpu.write_mem(SYNTHETIC_FRAMEBUFFER_BASE, &0xf800u16.to_le_bytes())
            .unwrap();
        sync_guest_framebuffer(&mut cpu, k);
        assert_eq!(k.framebuffer.resident_cpu().unwrap().pixels, before);
        assert_eq!(k.framebuffer.frame_counter, counter);
        // Direct framebuffer users outside a GX draw retain polling support.
        k.gx_draw_active = false;
        sync_guest_framebuffer(&mut cpu, k);
        assert_eq!(
            &k.framebuffer.resident_cpu().unwrap().pixels[..2],
            &0xf800u16.to_le_bytes()
        );
    }

    /// `SB_SETPARTS` hands us right-hand edges, with a trailing -1
    /// meaning "out to the right margin". Solitaire uses exactly
    /// `[70, -1]`, so part 1 must start at 70 and run to the edge.
    #[test]
    fn memory_division_heap_counts_shared_pages_and_releases_on_drop() {
        use memory_division::{MemoryDivision, ResizeError};
        let ram = MemoryDivision::new(32 * 4096, 16).unwrap();
        let mut parent = Heap::new(0x100000, 0x40000);
        assert!(parent.attach_ram(Some(ram.clone())));
        let a = parent.alloc(1).unwrap();
        let b = parent.alloc(1).unwrap();
        assert_eq!(ram.snapshot().program_used, 1);
        parent.free(a);
        assert_eq!(ram.snapshot().program_used, 1);
        parent.free(b);
        assert_eq!(ram.snapshot().program_used, 0);
        let a = parent.alloc(6 * 4096 - 8).unwrap();
        {
            let mut child = Heap::new(0x100000, 0x40000);
            assert!(child.attach_ram(Some(ram.clone())));
            child.alloc(6 * 4096 - 8).unwrap();
            assert_eq!(ram.snapshot().program_used, 12);
            assert_eq!(ram.resize(21), Err(ResizeError::InUse));
        }
        assert_eq!(ram.snapshot().program_used, 6);
        ram.resize(21).unwrap();
        assert!(parent.alloc(6 * 4096).is_none());
        parent.free(a);
        assert_eq!(ram.snapshot().program_used, 0);
        assert!(parent.alloc(6 * 4096).is_some());
        drop(parent);
        assert_eq!(ram.snapshot().program_used, 0);
    }

    #[test]
    fn memory_division_virtual_reserve_commit_decommit_release() {
        let ram = memory_division::MemoryDivision::new(64 * 4096, 32).unwrap();
        let mut heap = Heap::new(0x100000, 0x40000);
        assert!(heap.attach_ram(Some(ram.clone())));
        let initial = heap.free_bytes();
        let base = heap.virtual_alloc(0, 0x10000, true, false).unwrap();
        assert_eq!(ram.snapshot().program_used, 0);
        assert_eq!(heap.free_bytes(), initial - 0x10000);
        assert_eq!(heap.virtual_alloc(base + 1, 4096, false, true), Some(base));
        assert_eq!(ram.snapshot().program_used, 2);
        heap.virtual_alloc(base + 1, 4096, false, true).unwrap();
        assert_eq!(ram.snapshot().program_used, 2);
        assert!(heap
            .virtual_alloc(base + 0x10000, 4096, false, true)
            .is_none());
        assert!(!heap.virtual_free(base + 4096, 0, true));
        assert!(heap.virtual_free(base, 4096, false));
        assert_eq!(ram.snapshot().program_used, 1);
        assert!(heap.virtual_free(base, 0, true));
        assert_eq!(ram.snapshot().program_used, 0);
        assert_eq!(heap.free_bytes(), initial);
    }

    #[test]
    fn unchanged_native_window_paint_preserves_gpu_authority_without_readback() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        let mut cpu = StubCpu::new();
        let mut process = Process::map_into(
            image_based_at(0x10000, 0x1000),
            &mut cpu,
            &|_, _| None,
            &NullDispatcher,
        )
        .unwrap();
        let state = &mut process.state;
        state.framebuffer.resize(3, 2);
        let source = std::sync::Arc::new(RetainedTestImage {
            reads: AtomicUsize::new(0),
            fail: AtomicBool::new(true),
        });
        state.framebuffer.publish_gpu(source.clone()).unwrap();
        // Hidden startup controls must not invalidate a subsequent GL frame.
        state.controls.add_panel(controls::DialogPanel {
            hwnd: 0xdead4100,
            x: 0,
            y: 0,
            w: 3,
            h: 2,
            visible: false,
            border: false,
            caption: None,
            ok_pressed: false,
            caption_height: None,
            caption_command: Some(1),
            caption_help: false,
        });
        state.composite_controls();
        assert_eq!(source.reads.load(Ordering::Relaxed), 0);
        assert!(!state.framebuffer.cpu_resident());
        assert!(state.framebuffer.gpu_source().is_some());
        // Even an absent backing layer must not enter the CPU boundary.
        state.present_window_surfaces();
        let hwnd = 0xdead4000;
        let dc = state.gdi.create_memory_dc();
        let bm = state.gdi.create_compatible_bitmap(3, 2);
        state.gdi.select_into(dc, bm);
        state.window_dcs.insert(hwnd, dc);
        state.window_rects.insert(hwnd, (0, 0, 3, 2));
        state.window_visibility.insert(hwnd, true);
        let revision = state.framebuffer.revision();
        let epoch = state.framebuffer.authority_epoch();
        let identity = state.framebuffer.gpu_source().unwrap().clone();
        for _ in 0..1000 {
            state.present_window_surfaces();
        }
        // A retained window plus a hidden control still has no overlay to
        // compose when the host polls a newly presented frame.
        state.composite_controls();
        assert_eq!(source.reads.load(Ordering::Relaxed), 0);
        assert!(!state.framebuffer.cpu_resident());
        assert!(std::sync::Arc::ptr_eq(
            state.framebuffer.gpu_source().unwrap(),
            &identity
        ));
        assert_eq!(state.framebuffer.revision(), revision);
        assert_eq!(state.framebuffer.authority_epoch(), epoch);
        // Real changed GDI pixels must still be composited and published.
        source.fail.store(false, Ordering::Relaxed);
        gdi::Surface::Bitmap(state.gdi.bitmap_mut(bm).unwrap()).fill_rect(0, 0, 3, 2, 0x07e0);
        state.present_window_surfaces();
        assert_eq!(source.reads.load(Ordering::Relaxed), 1);
        assert!(state.framebuffer.gpu_source().is_none());
        assert_eq!(
            &state.framebuffer.resident_cpu().unwrap().pixels[..2],
            &[0xe0, 7]
        );
        assert_eq!(state.framebuffer.revision(), revision.wrapping_add(1));
        // A hidden window with changed backing pixels is also a no-op.
        state.framebuffer.publish_gpu(source.clone()).unwrap();
        source.fail.store(true, Ordering::Relaxed);
        state.window_visibility.insert(hwnd, false);
        gdi::Surface::Bitmap(state.gdi.bitmap_mut(bm).unwrap()).fill_rect(0, 0, 3, 2, 0x001f);
        let epoch = state.framebuffer.authority_epoch();
        state.present_window_surfaces();
        assert_eq!(source.reads.load(Ordering::Relaxed), 1);
        assert_eq!(state.framebuffer.authority_epoch(), epoch);
        assert!(!state.framebuffer.cpu_resident());
    }

    #[test]
    fn completed_native_window_paint_notifies_presentation_but_polling_does_not() {
        let mut cpu = StubCpu::new();
        let mut process = Process::map_into(
            image_based_at(0x10000, 0x1000),
            &mut cpu,
            &|_, _| None,
            &NullDispatcher,
        )
        .unwrap();
        let state = &mut process.state;
        let hwnd = 0xdead4000;
        let dc = state.gdi.create_memory_dc();
        let bm = state.gdi.create_compatible_bitmap(20, 20);
        state.gdi.select_into(dc, bm);
        state.window_dcs.insert(hwnd, dc);
        state.window_rects.insert(hwnd, (40, 50, 20, 20));
        state.window_visibility.insert(hwnd, true);
        let initial = state.framebuffer.frame_counter;
        gdi::Surface::Bitmap(state.gdi.bitmap_mut(bm).unwrap()).fill_rect(0, 0, 20, 20, 0xf800);
        state.present_window_surfaces();
        assert_eq!(state.framebuffer.frame_counter, initial.wrapping_add(1));
        let offset = ((55 * state.framebuffer.width + 45) * 2) as usize;
        assert_eq!(
            &state.framebuffer.resident_cpu().unwrap().pixels[offset..offset + 2],
            &0xf800u16.to_le_bytes()
        );
        let presented = state.framebuffer.frame_counter;
        state.composite_controls();
        state.composite_controls();
        assert_eq!(state.framebuffer.frame_counter, presented);
        state.framebuffer.fill(0x001f); // a subsequent EGL/DirectDraw presentation
        let direct_frame = state.framebuffer.frame_counter;
        state.present_window_surfaces(); // BeginPaint/EndPaint with no drawing
        assert_eq!(state.framebuffer.frame_counter, direct_frame);
        assert_eq!(
            &state.framebuffer.resident_cpu().unwrap().pixels[offset..offset + 2],
            &0x001fu16.to_le_bytes()
        );
        let presented = direct_frame;
        gdi::Surface::Bitmap(state.gdi.bitmap_mut(bm).unwrap()).fill_rect(0, 0, 20, 20, 0x07e0);
        state.present_window_surfaces();
        assert_eq!(state.framebuffer.frame_counter, presented.wrapping_add(1));
        assert_eq!(
            &state.framebuffer.resident_cpu().unwrap().pixels[offset..offset + 2],
            &0x07e0u16.to_le_bytes()
        );
        state.window_visibility.insert(hwnd, false);
        let hidden = state.framebuffer.frame_counter;
        state.present_window_surfaces();
        assert_eq!(state.framebuffer.frame_counter, hidden);
    }

    #[test]
    fn dialog_backing_at_legacy_canvas_handle_follows_its_client_origin() {
        for hwnd in [0xdead0001, 0xdead4100] {
            let mut cpu = StubCpu::new();
            let mut process = Process::map_into(
                image_based_at(0x10000, 0x1000),
                &mut cpu,
                &|_, _| None,
                &NullDispatcher,
            )
            .unwrap();
            let state = &mut process.state;
            assert_eq!(state.window_client_origin(0xdead0001), Some((0, 0)));
            state.controls.add_panel(controls::DialogPanel {
                hwnd,
                x: 20,
                y: 94,
                w: 180,
                h: 106,
                visible: true,
                border: true,
                caption: Some(String::new()),
                ok_pressed: false,
                caption_height: None,
                caption_command: Some(2),
                caption_help: false,
            });
            let child = state.controls.create(
                hwnd,
                controls::ControlClass::Static,
                1,
                String::new(),
                0x50000000,
                7,
                9,
                20,
                10,
            );
            let dc = state.gdi.create_memory_dc();
            let bm = state.gdi.create_compatible_bitmap(178, 90);
            state.gdi.select_into(dc, bm);
            state.gdi.bitmap_mut(bm).unwrap().painted = Some(vec![0; 178 * 90]);
            gdi::Surface::Bitmap(state.gdi.bitmap_mut(bm).unwrap()).fill_rect(3, 4, 4, 4, 0xf800);
            state.window_dcs.insert(hwnd, dc);
            assert!(!state.window_rects.contains_key(&hwnd));
            let painted = state.gdi.bitmap(bm).unwrap().pixels.clone();
            for y in [94, 140] {
                state.controls.panel_mut(hwnd).unwrap().y = y;
                assert_eq!(state.window_client_origin(hwnd), Some((21, y + 15)));
                assert_eq!(state.window_client_origin(child), Some((28, y + 24)));
                state.framebuffer.fill(0x07e0);
                state.composite_controls();
                let pixels = &state.framebuffer.resident_cpu().unwrap().pixels;
                let pixel = |x: usize, y: usize| {
                    let offset = (y * state.framebuffer.width as usize + x) * 2;
                    u16::from_le_bytes([pixels[offset], pixels[offset + 1]])
                };
                assert_eq!(pixel(24, y as usize + 19), 0xf800);
                assert_eq!(
                    pixel(3, 4),
                    0x07e0,
                    "dialog paint leaked to the screen origin"
                );
                assert_ne!(pixel(20, y as usize + 19), 0xf800);
                assert_eq!(state.gdi.bitmap(bm).unwrap().pixels, painted);
            }
            state.controls.panel_mut(hwnd).unwrap().visible = false;
            state.framebuffer.fill(0x07e0);
            state.composite_controls();
            assert!(state
                .framebuffer
                .resident_cpu()
                .unwrap()
                .pixels
                .chunks_exact(2)
                .all(|p| p == 0x07e0u16.to_le_bytes()));
        }
    }
    #[test]
    fn dialog_native_layers_use_client_origin_clip_and_preserve_list_frame() {
        use crate::controls::{ControlClass, DialogPanel};
        let mut cpu = StubCpu::new();
        let mut process = Process::map_into(
            image_based_at(0x10000, 0x1000),
            &mut cpu,
            &|_, _| None,
            &NullDispatcher,
        )
        .unwrap();
        let state = &mut process.state;
        let parent = 0xdead3000;
        state.controls.add_panel(DialogPanel {
            hwnd: parent,
            x: 20,
            y: 30,
            w: 200,
            h: 150,
            visible: true,
            border: true,
            caption: Some("Test".into()),
            ok_pressed: false,
            caption_height: None,
            caption_command: Some(1),
            caption_help: false,
        });
        let list = state.controls.create(
            parent,
            ControlClass::ListView,
            1011,
            String::new(),
            0x10800001,
            5,
            10,
            80,
            40,
        );
        state.window_rects.insert(list, (5, 10, 80, 40));
        assert!(!state.window_parents.contains_key(&list));
        let dc = state.gdi.create_memory_dc();
        let bm = state.gdi.create_compatible_bitmap(100, 70);
        state.gdi.select_into(dc, bm);
        gdi::Surface::Bitmap(state.gdi.bitmap_mut(bm).unwrap()).fill_rect(0, 0, 100, 70, 0xf800);
        state.window_dcs.insert(list, dc);
        let native = 0xdead4000;
        state.window_rects.insert(native, (110, 10, 20, 20));
        state.window_parents.insert(native, parent);
        let dc = state.gdi.create_memory_dc();
        let bm = state.gdi.create_compatible_bitmap(60, 60);
        state.gdi.select_into(dc, bm);
        gdi::Surface::Bitmap(state.gdi.bitmap_mut(bm).unwrap()).fill_rect(0, 0, 60, 60, 0x07e0);
        state.window_dcs.insert(native, dc);
        state.composite_controls();
        let pixel = |x: usize, y: usize| {
            let offset = (y * state.framebuffer.width as usize + x) * 2;
            u16::from_le_bytes([
                state.framebuffer.resident_cpu().unwrap().pixels[offset],
                state.framebuffer.resident_cpu().unwrap().pixels[offset + 1],
            ])
        };
        // Client origin is (21,45), not the screen origin or window origin.
        assert_eq!(pixel(27, 56), 0xf800);
        assert_eq!(pixel(26, 55), 0, "native paint erased WS_BORDER");
        assert_eq!(pixel(105, 94), 0);
        assert_ne!(pixel(5, 10), 0xf800);
        assert_ne!(pixel(106, 56), 0xf800);
        assert_ne!(pixel(27, 95), 0xf800);
        assert_eq!(pixel(132, 56), 0x07e0);
        assert_ne!(pixel(151, 56), 0x07e0);
        assert_ne!(pixel(132, 75), 0x07e0);
    }

    #[test]
    fn diagnostic_heap_fragmentation_reclaims_arena_without_overlap() {
        let ram = memory_division::MemoryDivision::new(256 * 4096, 128).unwrap();
        let mut heap = Heap::new(0x100000, 0x80000);
        assert!(heap.attach_ram(Some(ram.clone())));
        let free = heap.free_bytes();
        let mut slots = [None; 64];
        let mut seed = 0x51a7u32;
        for _ in 0..4096 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let slot = (seed >> 16) as usize % slots.len();
            if let Some((p, _)) = slots[slot].take() {
                heap.free(p);
            }
            let size = [1, 7, 8, 4095, 4096, 4097, 8191, 8193][(seed >> 8) as usize % 8];
            if let Some(p) = heap.alloc(size) {
                for &(q, n) in slots.iter().flatten() {
                    assert!(p + size <= q || q + n <= p, "overlapping live allocations");
                }
                assert_eq!(heap.msize(p), Some(size));
                slots[slot] = Some((p, size));
            }
        }
        for (p, _) in slots.into_iter().flatten() {
            heap.free(p);
        }
        assert_eq!(heap.free_bytes(), free);
        assert_eq!(ram.snapshot().program_used, 0);
        let large = heap
            .alloc(free - 8)
            .expect("free fragments were not coalesced");
        heap.free(large);
        assert_eq!(heap.free_bytes(), free);
    }

    #[test]
    fn diagnostic_virtual_commit_oom_is_atomic_and_recovers() {
        let ram = memory_division::MemoryDivision::new(16 * 4096, 8).unwrap();
        let mut heap = Heap::new(0x100000, 0x20000);
        assert!(heap.attach_ram(Some(ram.clone())));
        let free = heap.free_bytes();
        let base = heap.virtual_alloc(0, 0x10000, true, false).unwrap();
        assert_eq!(heap.virtual_alloc(base, 4097, false, true), Some(base));
        let committed = heap.virtual_block(base).unwrap().2;
        let used = ram.snapshot().program_used;
        assert_eq!(used, 2);
        assert_eq!(heap.virtual_alloc(base, 0x10000, false, true), None);
        assert_eq!(heap.virtual_block(base).unwrap().2, committed);
        assert_eq!(ram.snapshot().program_used, used);
        assert!(heap.virtual_free(base, 0, true));
        assert_eq!(ram.snapshot().program_used, 0);
        assert_eq!(heap.free_bytes(), free);
        let next = heap.virtual_alloc(0, 8 * 4096, true, true).unwrap();
        assert!(heap.virtual_free(next, 0, true));
    }

    #[test]
    fn fixed_arena_leases_are_exclusive_accounted_and_reversible() {
        let mut heap = Heap::new(0x10000, 0x10000);
        let available = heap.free_bytes();
        assert!(heap.reserve_arena_region(0x18000, 0x2000));
        assert_eq!(heap.free_bytes(), available - 0x2000);
        assert_eq!(heap.program_pages(), 2);
        assert!(!heap.reserve_arena_region(0x19000, 0x2000));
        assert!(!heap.reserve_arena_region(0x18001, 0x1000));
        assert!(!heap.reserve_arena_region(0xfffff000, 0x2000));
        let saved = heap.capture_snapshot();
        let mut restored = saved.restore(None).unwrap();
        assert_eq!(restored.free_bytes(), heap.free_bytes());
        let allocation = restored.alloc(0x7000).unwrap();
        assert!(allocation >= 0x1a000 || allocation + 0x7000 <= 0x18000);
        restored.free(allocation);
        restored.release_stack(0x18000, 0x2000);
        assert_eq!(restored.free_bytes(), available);
        assert_eq!(restored.program_pages(), 0);
        assert!(restored.alloc(available - 8).is_some());
    }

    #[test]
    fn released_stack_restores_budget_and_coalesces_the_heap() {
        let ram = memory_division::MemoryDivision::new(32 * 4096, 8).unwrap();
        let mut heap = Heap::new(0x100000, 0x10000);
        heap.attach_ram(Some(ram.clone()));
        let initial = heap.free_bytes();
        for _ in 0..100 {
            let base = heap.reserve_stack(8 * 4096).unwrap();
            assert_eq!(ram.snapshot().program_used, 8);
            heap.release_stack(base, 8 * 4096);
            heap.release_stack(base, 8 * 4096); // idempotent cleanup
            assert_eq!(ram.snapshot().program_used, 0);
            assert_eq!(heap.free_bytes(), initial);
        }
        assert!(heap.alloc(0xf000).is_some());
    }

    #[test]
    fn mapped_executable_keeps_metadata_without_a_second_payload() {
        let mut image = image_based_at(0x10000, 0x1000);
        image.sections[0].data[..4].copy_from_slice(&[1, 2, 3, 4]);
        let mut cpu = StubCpu::new();
        let process = Process::map_into(image, &mut cpu, &|_, _| None, &NullDispatcher).unwrap();
        assert_eq!(cpu.read_mem(0x11000, 4).unwrap(), vec![1, 2, 3, 4]);
        assert!(process.image.sections[0].data.is_empty());
        assert_eq!(process.image.sections[0].virtual_size, 0x1000);
    }

    #[test]
    fn memory_division_stack_is_resident_and_cannot_bypass_budget() {
        let ram = memory_division::MemoryDivision::new(16 * 4096, 8).unwrap();
        let mut heap = Heap::new(0x100000, 0x10000);
        assert!(heap.attach_ram(Some(ram.clone())));
        assert!(heap.reserve_stack(9 * 4096).is_none());
        assert_eq!(ram.snapshot().program_used, 0);
        heap.reserve_stack(8 * 4096).unwrap();
        assert_eq!(ram.snapshot().program_used, 8);
        assert!(heap.alloc(1).is_none());
    }

    #[test]
    fn ce_memory_layout_uses_pe_reservation_and_private_slot_bounds() {
        let mut image = image_based_at(0x10000, 0x509000);
        image.subsystem = 9;
        image.stack_reserve = 0x10000;
        assert_eq!(
            private_process_layout(&image),
            Some((0x520000, 0x10000, 0x530000))
        );
        image.stack_reserve = 0x30000;
        assert_eq!(
            private_process_layout(&image),
            Some((0x520000, 0x30000, 0x550000))
        );
        image.image_base = 0x30000000;
        assert!(private_process_layout(&image).is_none());
        image.image_base = 0x10000;
        image.subsystem = 2;
        assert!(private_process_layout(&image).is_none());
    }

    #[test]
    fn ce_memory_layout_stack_and_overflow_arena_do_not_overlap_allocations() {
        let mut heap = Heap::new(0x100000, 0x10000);
        heap.add_region(HEAP_BASE, 0x10000);
        let stack = heap.reserve_stack(0x4000).unwrap();
        assert_eq!(stack, 0x10c000);
        let low = heap.alloc(0xbff8).unwrap();
        assert_eq!(low, 0x100008);
        let high = heap.alloc(0x8000).unwrap();
        assert!(high >= HEAP_BASE);
        assert_eq!(heap.msize(high), Some(0x8000));
        assert!(heap.contains_range(high, 0x8000));
        assert!(!heap.contains_range(0x1fff0000, 0x1000));
        heap.free(high);
        heap.free(low);
        assert_eq!(heap.free_bytes(), 0x1c000);
        assert_eq!(heap.reserve_stack(0x4000), Some(0x108000));
    }

    #[test]
    fn status_bar_part_spans_follow_edges() {
        let mut bar = StatusBar::default();
        bar.set_parts(vec![70, -1]);
        assert_eq!(bar.part_span(0, 240), (0, 70));
        assert_eq!(bar.part_span(1, 240), (70, 240));
    }

    /// An unset trailing edge behaves like -1 rather than collapsing
    /// the part to zero width.
    #[test]
    fn status_bar_missing_edge_runs_to_margin() {
        let mut bar = StatusBar::default();
        bar.set_parts(vec![50]);
        assert_eq!(bar.part_span(0, 200), (0, 50));
        assert_eq!(bar.part_span(1, 200), (50, 200));
    }

    /// `SB_SETTEXT` may address a high part before the lower ones
    /// exist; the sparse vector has to grow instead of panicking.
    #[test]
    fn status_bar_set_text_grows_sparsely() {
        let mut bar = StatusBar::default();
        bar.set_part_text(3, "Score: 0".into());
        assert_eq!(bar.part_text.len(), 4);
        assert_eq!(bar.part_text[3], "Score: 0");
        assert!(bar.part_text[0].is_empty());
        assert!(bar.dirty);
    }

    /// Re-setting identical text must not mark the bar dirty — the
    /// game re-sends both parts on every timer tick.
    #[test]
    fn status_bar_identical_text_is_not_dirty() {
        let mut bar = StatusBar::default();
        bar.set_part_text(0, "Time: 0 ".into());
        bar.dirty = false;
        bar.set_part_text(0, "Time: 0 ".into());
        assert!(!bar.dirty);
        bar.set_part_text(0, "Time: 1 ".into());
        assert!(bar.dirty);
    }

    /// The strip occupies the bottom `height` rows and nothing above.
    #[test]
    fn status_bar_renders_only_bottom_strip() {
        let mut bm = crate::gdi::Bitmap::new(64, 40);
        {
            let mut surf = Surface::Bitmap(&mut bm);
            surf.fill_rect(0, 0, 64, 40, 0x07E0); // green field
            let mut bar = StatusBar {
                height: 16,
                ..Default::default()
            };
            bar.set_parts(vec![30, -1]);
            bar.set_part_text(0, "Time: 0".into());
            bar.render(&mut surf);
        }
        let px = |x: usize, y: usize| -> u16 {
            let o = (y * 64 + x) * 2;
            u16::from_le_bytes([bm.pixels[o], bm.pixels[o + 1]])
        };
        // Untouched above the strip.
        assert_eq!(px(0, 0), 0x07E0);
        assert_eq!(px(63, 23), 0x07E0);
        // Highlight row, then face colour below it.
        assert_eq!(px(0, 24), 0xFFFF);
        assert_eq!(px(63, 39), 0xC618);
    }

    #[test]
    fn heap_alloc_then_free_round_trips() {
        let mut h = Heap::new(0x1000_0000, 0x1_0000);
        let initial_free = h.free_bytes();
        let a = h.alloc(64).unwrap();
        let b = h.alloc(128).unwrap();
        assert!(b > a);
        assert!(h.free_bytes() < initial_free);
        assert_eq!(h.msize(a), Some(64));
        assert_eq!(h.msize(b), Some(128));
        h.free(a);
        h.free(b);
        // After freeing both, the heap should be fully coalesced.
        assert_eq!(h.free_bytes(), initial_free);
    }

    #[test]
    fn heap_free_coalesces_both_neighbours_in_address_order() {
        let mut heap = Heap::new(0x1000, 0x1000);
        let first = heap.alloc(24).unwrap();
        let middle = heap.alloc(24).unwrap();
        let last = heap.alloc(24).unwrap();
        heap.free(first);
        heap.free(last);
        assert_eq!(heap.free, [(0x1000, 32), (0x1040, 0xfc0)]);
        heap.free(middle);
        assert_eq!(heap.free, [(0x1000, 0x1000)]);
        assert_eq!(heap.alloc(24), Some(first));
    }

    #[test]
    fn heap_free_retains_full_coalescing_after_adding_an_arena() {
        let mut heap = Heap::new(0x1000, 0x1000);
        let first = heap.alloc(24).unwrap();
        heap.add_region(0x2000, 0x1000);
        heap.add_region(0x4000, 0x1000);
        heap.free(first);
        assert_eq!(heap.free, [(0x1000, 0x2000), (0x4000, 0x1000)]);
        assert_eq!(heap.alloc(24), Some(first));
    }

    #[test]
    fn heap_returns_aligned_pointers() {
        let mut h = Heap::new(0x1000_0000, 0x1_0000);
        let a = h.alloc(1).unwrap();
        let b = h.alloc(7).unwrap();
        assert_eq!(a % 8, 0);
        assert_eq!(b % 8, 0);
    }

    #[test]
    fn heap_exhaustion_returns_none() {
        let mut h = Heap::new(0x1000_0000, 0x80);
        let _ = h.alloc(60).unwrap();
        // Header overhead leaves only ~52 bytes free; 60 should fail.
        assert!(h.alloc(60).is_none());
    }

    /// A `StubCpu` that rejects overlapping `map_region` calls, the way
    /// `unicorn`'s `mem_map` does (`UC_ERR_MAP`). `StubCpu` itself is
    /// tolerant — it merges overlapping ranges into its page map — so a
    /// loader bug that double-maps an address range is invisible to it.
    /// That is exactly how the slot-0 alias collision reached a release
    /// build: every unit test passed while real ARM images based at
    /// `0x10000` failed to load at all.
    struct StrictMapCpu {
        inner: StubCpu,
        mapped: Vec<(u32, u32)>,
        last_slice_timeout: Option<u64>,
    }

    impl StrictMapCpu {
        fn new() -> Self {
            Self {
                inner: StubCpu::new(),
                mapped: Vec::new(),
                last_slice_timeout: None,
            }
        }
    }

    impl Cpu for StrictMapCpu {
        fn arch(&self) -> Arch {
            self.inner.arch()
        }

        fn map_region(&mut self, va: u32, size: u32, prot: Prot) -> Result<(), CpuError> {
            let end = va.saturating_add(size);
            for (s, e) in &self.mapped {
                if va < *e && end > *s {
                    return Err(CpuError::Backend(format!(
                        "mem_map: MAP (0x{va:08x}..0x{end:08x} overlaps 0x{s:08x}..0x{e:08x})"
                    )));
                }
            }
            self.mapped.push((va, end));
            self.inner.map_region(va, size, prot)
        }

        fn write_mem(&mut self, va: u32, data: &[u8]) -> Result<(), CpuError> {
            self.inner.write_mem(va, data)
        }

        fn read_mem(&mut self, va: u32, len: u32) -> Result<Vec<u8>, CpuError> {
            self.inner.read_mem(va, len)
        }

        fn read_reg(&mut self, reg: pocket_cpu::regs::ArmReg) -> Result<u32, CpuError> {
            self.inner.read_reg(reg)
        }

        fn write_reg(&mut self, reg: pocket_cpu::regs::ArmReg, value: u32) -> Result<(), CpuError> {
            self.inner.write_reg(reg, value)
        }

        fn add_code_hook(&mut self, va: u32) -> Result<(), CpuError> {
            self.inner.add_code_hook(va)
        }

        fn add_code_hook_range(&mut self, lo: u32, hi: u32) -> Result<(), CpuError> {
            self.inner.add_code_hook_range(lo, hi)
        }

        fn add_instruction_hook(&mut self, va: u32) -> Result<(), CpuError> {
            self.inner.add_instruction_hook(va)
        }

        fn run_until_hook(
            &mut self,
            start_va: u32,
            max_instructions: u64,
        ) -> Result<StopReason, CpuError> {
            self.inner.run_until_hook(start_va, max_instructions)
        }

        fn request_stop(&mut self) {
            self.inner.request_stop()
        }

        fn set_slice_timeout_us(&mut self, timeout_us: u64) -> Result<(), CpuError> {
            self.last_slice_timeout = Some(timeout_us);
            Ok(())
        }
    }

    pub(super) fn image_based_at(image_base: u32, text_size: u32) -> LoadedImage {
        LoadedImage {
            source_path: "test".into(),
            machine: pocket_pe::machine::ARM,
            subsystem: pocket_pe::subsystem::WINDOWS_CE_GUI,
            subsystem_version: (4, 0),
            ce_entry_thumb: None,
            image_base,
            stack_reserve: 0x10000,
            size_of_image: text_size + 0x1000,
            entry_point: 0x1000,
            sections: vec![LoadedSection {
                name: ".text".into(),
                virtual_address: 0x1000,
                virtual_size: text_size,
                characteristics: 0x6000_0020,
                data: vec![0u8; text_size as usize],
            }],
            imports: vec![],
            exports: IndexMap::new(),
            resources: vec![],
            managed_runtime: None,
        }
    }

    #[test]
    fn child_process_inherits_display_rotation_without_held_input() {
        let mut cpu = StubCpu::new();
        let mut parent = Process::map_into(
            image_based_at(0x10000, 0x1000),
            &mut cpu,
            &|_, _| None,
            &NullDispatcher,
        )
        .unwrap();
        let (handle, _) = parent.state.object_handles.new_child().unwrap();
        parent
            .state
            .pending_input
            .push_back(InputEvent::KeyboardRotation { turns: 3 });
        parent
            .state
            .pending_input
            .push_back(InputEvent::KeyDown { vk: gapi::VK_DOWN });

        let context = parent.state.child_handle_context(handle).unwrap();
        let mut child_cpu = StubCpu::new();
        let mut child = Process::map_into(
            image_based_at(0x10000, 0x1000),
            &mut child_cpu,
            &|_, _| None,
            &NullDispatcher,
        )
        .unwrap();
        child.state.attach_handle_context(context).unwrap();
        assert_eq!(child.state.async_keys.display_turns, 3);
        assert!(!child.state.async_keys.is_down(gapi::VK_DOWN));
        assert!(child.state.pending_input.is_empty());
    }

    #[test]
    fn ce_implicit_process_termination_precedes_message_return() {
        let mut cpu = StubCpu::new();
        let mut process = Process::map_into(
            image_based_at(0x10000, 0x1000),
            &mut cpu,
            &|_, _| None,
            &NullDispatcher,
        )
        .unwrap();
        process.state.message_frames.insert(
            0,
            vec![DispatchMessageFrame {
                message: 0,
                args: [0x1234, 2, 0, 0],
                sp: 0x2222,
                lr: 0x3333,
                nonvolatile: [0; 8],
            }],
        );
        let worker = GuestThread::new(
            0x11000, 0, 0x50000, 0x1000, 0xf000fe00, 0x11000, 0xdead7c00, [0; 17],
        );
        process.state.threads.push(worker);
        cpu.write_reg(ArmReg::R0, CE_CURRENT_PROCESS_HANDLE)
            .unwrap();
        cpu.write_reg(ArmReg::R1, 17).unwrap();
        cpu.write_reg(ArmReg::Lr, 0x4444).unwrap();
        run_main_loop(&mut cpu, &mut process, &mut NullDispatcher, 100, 1).unwrap();
        assert_eq!(process.state.process_exit_code, Some(17));
        assert!(process.state.threads[0].finished);
        assert_eq!(process.state.threads[0].exit_code, Some(17));
        assert!(process.state.message_frames.is_empty());
        // Actual syscall arguments were not replaced by the WndProc frame.
        assert_eq!(cpu.read_reg(ArmReg::R0).unwrap(), CE_CURRENT_PROCESS_HANDLE);
        assert_eq!(cpu.read_reg(ArmReg::Lr).unwrap(), 0x4444);
    }

    #[test]
    fn ce_implicit_process_termination_failure_preserves_message_frame() {
        let mut cpu = StubCpu::new();
        let mut process = Process::map_into(
            image_based_at(0x10000, 0x1000),
            &mut cpu,
            &|_, _| None,
            &NullDispatcher,
        )
        .unwrap();
        process.state.message_frames.insert(
            0,
            vec![DispatchMessageFrame {
                message: 0,
                args: [0x1234, 2, 0, 0],
                sp: 0x2222,
                lr: 0x3333,
                nonvolatile: [0; 8],
            }],
        );
        cpu.write_reg(ArmReg::R0, 0xdeadbeef).unwrap();
        cpu.write_reg(ArmReg::R1, 17).unwrap();
        cpu.write_reg(ArmReg::Lr, 0x11000).unwrap();
        run_main_loop(&mut cpu, &mut process, &mut NullDispatcher, 100, 1).unwrap();
        assert_eq!(process.state.process_exit_code, None);
        assert_eq!(
            process.state.message_frames[&0].last().unwrap().args[0],
            0x1234
        );
        assert_eq!(process.state.thread_last_errors[&0], 6);
        assert_eq!(cpu.read_reg(ArmReg::R0).unwrap(), 0);
    }

    #[test]
    fn hybrid_byte_copy_hooks_only_the_host_fallback() {
        let mut cpu = StubCpu::new();
        let mut image = image_based_at(0x10000, 0x1000);
        image.imports.push(pocket_pe::ImportSymbol {
            dll: "COREDLL.dll".into(),
            binding: ImportBinding::Name("memcpy".into()),
            iat_va: 0x11080,
        });
        let process = Process::map_into(image, &mut cpu, &|_, _| None, &NullDispatcher).unwrap();
        let entry = cpu.read_u32_le(0x11080).unwrap();
        let fallback = entry + 28;
        assert_eq!(process.thunk_by_va[&entry], process.thunk_by_va[&fallback]);
        // StubCpu reports the first installed hook: it must be the tail,
        // not the native entry or a range swallowing the fast path.
        assert_eq!(
            cpu.run_until_hook(entry, 100).unwrap(),
            StopReason::Hook(fallback)
        );
        assert_eq!(cpu.read_u32_le(entry).unwrap(), 0xe3520001);
    }

    #[cfg(feature = "unicorn-tests")]
    #[test]
    fn arm_breakpoint_is_decoded_from_live_code() {
        for (opcode, late, saved_hook) in [
            (WINCE_BREAKPOINT, false, false),
            (WINCE_BREAKPOINT, false, true),
            (WINCE_BREAKPOINT, true, false),
            (0xe7f0_00f0, true, false), // ARM UDF, not a CE breakpoint
        ] {
            let mut cpu = pocket_cpu::unicorn::UnicornCpu::new().unwrap();
            let mut image = image_based_at(0x10000, 0x1000);
            let entry = 0x11000;
            let code = &mut image.sections[0].data;
            if !late {
                code[..4].copy_from_slice(&opcode.to_le_bytes());
            }
            code[4..8].copy_from_slice(&0xe280_0001u32.to_le_bytes()); // add r0, r0, #1
            code[8..12].copy_from_slice(&ARM_BX_LR);
            let mut process =
                Process::map_into(image, &mut cpu, &|_, _| None, &NullDispatcher).unwrap();
            if saved_hook {
                cpu.add_instruction_hook(entry).unwrap();
            }
            if late {
                cpu.write_mem(entry, &opcode.to_le_bytes()).unwrap();
            }
            cpu.write_reg(ArmReg::R0, 41).unwrap();
            let result = resume_main_loop(
                &mut cpu,
                &mut process,
                &mut NullDispatcher,
                100,
                5,
                None,
                ResumePoint {
                    main_entry: entry,
                    pc: entry,
                },
            );
            if opcode == WINCE_BREAKPOINT {
                result.unwrap();
                assert_eq!(cpu.read_reg(ArmReg::R0).unwrap(), 42);
            } else {
                assert!(
                    matches!(result, Err(KernelError::Cpu(CpuError::InvalidInstruction(pc))) if pc == entry)
                );
            }
        }
    }

    #[cfg(feature = "unicorn-tests")]
    #[test]
    fn char_next_w_guest_read_failure_returns_to_the_checked_handler() {
        struct DispatcherProbe {
            pointer: u32,
            called: bool,
        }

        impl Dispatcher for DispatcherProbe {
            fn dispatch(
                &mut self,
                cpu: &mut dyn Cpu,
                thunk: &Thunk,
                _state: &mut KernelState,
            ) -> Result<DispatchOutcome, KernelError> {
                assert_eq!(thunk.friendly_name.as_deref(), Some("CharNextW"));
                assert_eq!(cpu.read_reg(ArmReg::R0)?, self.pointer);
                self.called = true;
                Ok(DispatchOutcome::Halt)
            }
        }

        let mut cpu = pocket_cpu::unicorn::UnicornCpu::new().unwrap();
        let mut image = image_based_at(0x10000, 0x1000);
        image.imports.push(pocket_pe::ImportSymbol {
            dll: "coredll.dll".into(),
            binding: pocket_pe::ImportBinding::Name("CharNextW".into()),
            iat_va: 0x11080,
        });
        let mut process =
            Process::map_into(image, &mut cpu, &|_, _| None, &NullDispatcher).unwrap();
        let entry = cpu.read_u32_le(0x11080).unwrap();
        let protected = 0x1200_0000;
        cpu.map_region(protected, 0x1000, Prot::EXEC).unwrap();
        for pointer in [protected, protected + 0x1000] {
            cpu.write_reg(ArmReg::R0, pointer).unwrap();
            let mut probe = DispatcherProbe {
                pointer,
                called: false,
            };
            resume_main_loop(
                &mut cpu,
                &mut process,
                &mut probe,
                100,
                2,
                None,
                ResumePoint {
                    main_entry: 0x11000,
                    pc: entry,
                },
            )
            .unwrap();
            assert!(probe.called);
        }
    }

    #[test]
    fn instruction_limit_still_services_host_hook() {
        let mut loader_cpu = StubCpu::new();
        let mut process = Process::map_into(
            image_based_at(0x10000, 0x1000),
            &mut loader_cpu,
            &|_, _| None,
            &NullDispatcher,
        )
        .unwrap();
        // A hook-free stub exhausts its budget on every slice. The loader's
        // stub has exit hooks, so use a fresh CPU for this specific path.
        let mut cpu = StrictMapCpu::new();
        cpu.map_region(0x11000, 0x1000, Prot::READ | Prot::WRITE | Prot::EXEC)
            .unwrap();
        cpu.write_mem(0x11000, &0xeafffffeu32.to_le_bytes())
            .unwrap();
        struct StopHook(usize);
        impl FrameHook for StopHook {
            fn on_frame(&mut self, state: &mut KernelState) -> FrameAction {
                self.0 += 1;
                state
                    .pending_input
                    .push_back(InputEvent::KeyDown { vk: 0x28 });
                FrameAction::Stop
            }
        }
        let mut hook = StopHook(0);
        run_main_loop_with_hook(
            &mut cpu,
            &mut process,
            &mut NullDispatcher,
            100,
            2,
            Some(&mut hook),
        )
        .unwrap();
        assert_eq!(hook.0, 1);
        // No audio or API hooks are needed for the host to regain control.
        assert_eq!(cpu.last_slice_timeout, Some(20_000));
        assert_eq!(
            process.state.pending_input.front(),
            Some(&InputEvent::KeyDown { vk: 0x28 })
        );
    }

    #[test]
    fn static_directdraw_frames_do_not_delay_frontend_input_until_readback() {
        let mut loader_cpu = StubCpu::new();
        let mut process = Process::map_into(
            image_based_at(0x10000, 0x1000),
            &mut loader_cpu,
            &|_, _| None,
            &NullDispatcher,
        )
        .unwrap();
        let mut cpu = StubCpu::new();
        cpu.map_region(0x11000, 0x1000, Prot::READ | Prot::WRITE | Prot::EXEC)
            .unwrap();
        cpu.write_mem(0x11000, &0xeafffffeu32.to_le_bytes())
            .unwrap();
        let started = Instant::now();
        let mut calls = 0;
        let before = process.state.framebuffer.frame_counter;
        let mut hook = |state: &mut KernelState| {
            assert_eq!(
                state.framebuffer.frame_counter, before,
                "a static image is not an input clock"
            );
            assert!(
                started.elapsed() < Duration::from_millis(200),
                "frontend inherited the 250 ms readback backoff"
            );
            let event = match calls {
                0 => {
                    state.direct_fb_frames += 1;
                    InputEvent::KeyDown { vk: 0x27 }
                }
                1 => InputEvent::KeyUp { vk: 0x27 },
                2 => InputEvent::KeyDown { vk: 0x27 },
                _ => InputEvent::KeyUp { vk: 0x27 },
            };
            state.pending_input.push_back(event);
            calls += 1;
            if calls == 4 {
                FrameAction::Stop
            } else {
                std::thread::sleep(Duration::from_millis(6));
                FrameAction::Continue
            }
        };
        run_main_loop_with_hook(
            &mut cpu,
            &mut process,
            &mut NullDispatcher,
            100,
            0,
            Some(&mut hook),
        )
        .unwrap();
        assert_eq!(calls, 4);
        assert_eq!(
            process
                .state
                .pending_input
                .iter()
                .copied()
                .collect::<Vec<_>>(),
            vec![
                InputEvent::KeyDown { vk: 0x27 },
                InputEvent::KeyUp { vk: 0x27 },
                InputEvent::KeyDown { vk: 0x27 },
                InputEvent::KeyUp { vk: 0x27 }
            ]
        );
    }

    /// Regression test for the slot-0 alias collision. A standard
    /// Windows Mobile EXE is based at `0x10000` — the same address as
    /// the slot alias window — and its sections may extend well past
    /// the 128 KiB window (Call of Duty 2's `.data` alone is 3 MiB).
    /// Mapping the alias unconditionally made `mem_map` fail and
    /// aborted the load for every such image.
    #[test]
    fn image_based_in_slot_zero_does_not_double_map() {
        // 3 MiB of .text, comfortably past the 0x30000 alias end.
        let img = image_based_at(0x10000, 0x30_0000);
        let mut cpu = StrictMapCpu::new();
        let p = Process::map_into(img, &mut cpu, &|_, _| None, &NullDispatcher)
            .expect("an image based at 0x10000 must load without an alias collision");
        assert_eq!(p.image.entry_va(), 0x11000);
    }

    #[test]
    fn thumb_tagged_arm_leaf_entry_keeps_arm_mode() {
        for constant in [0u32, 1, 255] {
            let mut image = image_based_at(0x10000, 0x1000);
            image.machine = machine::THUMB;
            image.sections[0].data[..4].copy_from_slice(&(0xe3a0_0000 | constant).to_le_bytes());
            image.sections[0].data[4..8].copy_from_slice(&0xe12f_ff1eu32.to_le_bytes());
            let mut cpu = StubCpu::new();
            let process =
                Process::map_into(image, &mut cpu, &|_, _| None, &NullDispatcher).unwrap();
            assert!(!image_uses_thumb_entry(&mut cpu, &process.image).unwrap());
        }

        let mut image = image_based_at(0x10000, 0x1000);
        image.machine = machine::THUMB;
        image.sections[0].data[..4].copy_from_slice(&[0x01, 0x20, 0x70, 0x47]);
        let mut cpu = StubCpu::new();
        let process = Process::map_into(image, &mut cpu, &|_, _| None, &NullDispatcher).unwrap();
        assert!(image_uses_thumb_entry(&mut cpu, &process.image).unwrap());
    }

    #[test]
    fn thumb_tagged_arm_dll_attach_stub_keeps_arm_mode() {
        for (words, thumb) in [
            ([0xe52d_e004u32, 0xe351_0001], false),
            ([0xe52d_e004, 0x4770_2001], true),
            ([0x2901_b500, 0xbd00_2001], true),
        ] {
            let mut image = image_based_at(0x10000, 0x1000);
            image.machine = machine::THUMB;
            for (slot, word) in image.sections[0].data[..8].chunks_exact_mut(4).zip(words) {
                slot.copy_from_slice(&word.to_le_bytes());
            }
            let mut cpu = StubCpu::new();
            let process =
                Process::map_into(image, &mut cpu, &|_, _| None, &NullDispatcher).unwrap();
            assert_eq!(
                image_uses_thumb_entry(&mut cpu, &process.image).unwrap(),
                thumb
            );
        }
    }

    /// An image based *above* slot 0 still gets the alias window, since
    /// its CRT startup addresses itself through slot-relative pointers
    /// and nothing is mapped at `0x10000` to collide with.
    #[test]
    fn image_based_above_slot_zero_still_gets_alias() {
        let img = image_based_at(0x40_0000, 0x2000);
        let mut cpu = StrictMapCpu::new();
        Process::map_into(img, &mut cpu, &|_, _| None, &NullDispatcher)
            .expect("an image based above slot 0 must still load");
        // The alias window is present and readable.
        cpu.read_mem(SLOT_ALIAS_BASE + 0x1000, 4)
            .expect("slot alias window must be mapped for a high-based image");
    }

    #[test]
    fn dynamic_arm_float_exports_use_the_static_thunk_by_name_and_ordinal() {
        struct MathExports;

        impl Dispatcher for MathExports {
            fn dispatch(
                &mut self,
                _cpu: &mut dyn Cpu,
                _thunk: &Thunk,
                _kernel: &mut KernelState,
            ) -> Result<DispatchOutcome, KernelError> {
                panic!("this test only maps exports");
            }

            fn dynamic_names(&self, dll: &str) -> Vec<String> {
                if dll == "coredll.dll" {
                    ["__muls", "#2026", "ord:2026", "#2027"]
                        .into_iter()
                        .map(str::to_string)
                        .collect()
                } else {
                    Vec::new()
                }
            }
        }

        let mut cpu = StubCpu::new();
        let process = Process::map_into(
            image_based_at(0x10000, 0x1000),
            &mut cpu,
            &|dll, ordinal| match (dll, ordinal) {
                ("coredll.dll", 2026) => Some("__muls".into()),
                ("coredll.dll", 2027) => Some("__muld".into()),
                _ => None,
            },
            &MathExports,
        )
        .unwrap();
        let exports = &process.state.dynamic_exports[&0x1000_0000];
        let expected = native_thunks::thunk_bytes(
            &native_thunks::native_thunk_for("coredll.dll", "__muls").unwrap(),
        );
        for name in ["__muls", "#2026", "ord:2026"] {
            assert_eq!(cpu.read_mem(exports[name], THUNK_STRIDE).unwrap(), expected);
        }
        let stub = return_stub_bytes(Arch::Arm);
        assert_eq!(cpu.read_mem(exports["#2027"], 8).unwrap(), stub);
    }

    #[test]
    fn checkpoint_restores_panel_ownership_and_migrates_old_callback_slots() {
        let mut state = crate::test_support::fresh_kernel();
        state.framebuffer.directdraw.main_panel_lock = true;
        state.framebuffer.directdraw.panel_boundary_seen = true;
        state.window_procs.insert(123, 0x11000);
        state.window_extra.insert((123, i32::MIN), 0x23000);
        state.window_extra.insert((123, 4), 77);
        state.hardware_keyboard_disabled = true;
        for _ in 0..2 {
            let saved = state.capture_snapshot().unwrap();
            state = crate::test_support::fresh_kernel();
            saved.restore(&mut state).unwrap();
            assert!(state.framebuffer.directdraw.main_panel_lock);
            assert!(!state.framebuffer.directdraw.panel_boundary_seen);
            assert!(state.hardware_keyboard_disabled);
            assert_eq!(state.previous_window_adapters.get(&123), Some(&0x23000));
            assert!(!state.window_extra.contains_key(&(123, i32::MIN)));
            assert_eq!(state.window_extra[&(123, 4)], 77);
        }
    }

    #[test]
    fn disabled_keyboard_preserves_queued_input_and_stylus() {
        let mut state = crate::test_support::fresh_kernel();
        let press = InputEvent::KeyDown { vk: 65 };
        state.pending_input.push_back(press);
        state.hardware_keyboard_disabled = true;
        let mut hook = |s: &mut KernelState| {
            s.pending_input.push_back(press);
            s.pending_input
                .push_back(InputEvent::PointerDown { x: 1, y: 2 });
            FrameAction::Continue
        };
        state.poll_host_input(&mut hook);
        assert!(matches!(
            state.pop_pending_input(),
            Some(InputEvent::KeyDown { vk: 65 })
        ));
        assert!(matches!(
            state.pop_pending_input(),
            Some(InputEvent::PointerDown { .. })
        ));
        assert!(state.pending_input.is_empty());
        state.hardware_keyboard_disabled = false;
        state.poll_host_input(&mut hook);
        assert!(matches!(
            state.pop_pending_input(),
            Some(InputEvent::KeyDown { .. })
        ));
    }

    #[test]
    fn arm_window_adapter_via_ip_checks_full_record_before_changing_registers() {
        use native_thunks::window_callback;
        let mut cpu = StubCpu::new();
        let mut process = Process::map_into(
            image_based_at(0x10000, 0x1000),
            &mut cpu,
            &|_, _| None,
            &NullDispatcher,
        )
        .unwrap();
        let pc = process.stack_top - 32;
        cpu.write_reg(ArmReg::Pc, pc).unwrap();
        cpu.write_reg(ArmReg::Sp, pc - 64).unwrap();
        cpu.write_reg(ArmReg::R0, 123).unwrap();
        cpu.write_reg(ArmReg::Lr, 0x11100).unwrap();
        cpu.write_reg(ArmReg::R12, 42).unwrap();
        let adapter: Vec<_> = [0xe59f0004u32, 0xe59fc004, 0xe1a0f00c, 456, 0x11000]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        cpu.write_mem(pc, &adapter).unwrap();
        assert_eq!(window_callback(&process, &mut cpu, pc).unwrap(), None);
        process.state.window_procs.insert(123, pc);
        cpu.write_mem(pc + 8, &[0]).unwrap();
        assert_eq!(window_callback(&process, &mut cpu, pc).unwrap(), None);
        cpu.write_mem(pc, &adapter).unwrap();
        cpu.write_mem(pc + 16, &pc.to_le_bytes()).unwrap();
        assert_eq!(window_callback(&process, &mut cpu, pc).unwrap(), None);
        let short = process.stack_top - 16;
        cpu.write_mem(short, &adapter[..16]).unwrap();
        cpu.write_reg(ArmReg::Pc, short).unwrap();
        process.state.window_procs.insert(123, short);
        assert_eq!(window_callback(&process, &mut cpu, short).unwrap(), None);
        assert_eq!(cpu.read_reg(ArmReg::R0).unwrap(), 123);
        assert_eq!(cpu.read_reg(ArmReg::R12).unwrap(), 42);
        cpu.write_reg(ArmReg::Pc, pc).unwrap();
        process.state.window_procs.insert(123, 0x11000);
        cpu.write_mem(pc, &adapter).unwrap();
        assert_eq!(window_callback(&process, &mut cpu, pc).unwrap(), None);
        process.state.previous_window_adapters.insert(123, pc);
        assert_eq!(
            window_callback(&process, &mut cpu, pc).unwrap(),
            Some(0x11000)
        );
        assert_eq!(cpu.read_reg(ArmReg::R0).unwrap(), 456);
        assert_eq!(cpu.read_reg(ArmReg::R12).unwrap(), 0x11000);
        assert_eq!(cpu.read_reg(ArmReg::Lr).unwrap(), 0x11100);
        assert!(cpu.check_guest_access(pc, 4, Prot::EXEC).is_err());
    }

    #[test]
    fn arm_window_adapter_requires_registration_live_stack_and_executable_target() {
        use native_thunks::window_callback;
        let mut cpu = StubCpu::new();
        let mut process = Process::map_into(
            image_based_at(0x10000, 0x1000),
            &mut cpu,
            &|_, _| None,
            &NullDispatcher,
        )
        .unwrap();
        let pc = process.stack_top - 32;
        cpu.write_reg(ArmReg::Pc, pc).unwrap();
        cpu.write_reg(ArmReg::Sp, pc - 64).unwrap();
        cpu.write_reg(ArmReg::R0, 123).unwrap();
        cpu.write_reg(ArmReg::Lr, 0x11100).unwrap();
        let adapter: Vec<_> = [0xe59f0000u32, 0xe59ff000, 456, 0x11000]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        cpu.write_mem(pc, &adapter).unwrap();
        assert_eq!(window_callback(&process, &mut cpu, pc).unwrap(), None);
        process.state.window_extra.insert((123, 4), pc);
        cpu.write_mem(pc + 12, &pc.to_le_bytes()).unwrap();
        assert_eq!(window_callback(&process, &mut cpu, pc).unwrap(), None);
        cpu.write_mem(pc, &adapter).unwrap();
        cpu.write_mem(pc, &[1]).unwrap();
        assert_eq!(window_callback(&process, &mut cpu, pc).unwrap(), None);
        cpu.write_mem(pc, &adapter).unwrap();
        cpu.write_reg(ArmReg::Sp, pc + 4).unwrap();
        assert_eq!(window_callback(&process, &mut cpu, pc).unwrap(), None);
        cpu.write_reg(ArmReg::Sp, pc - 64).unwrap();
        assert_eq!(cpu.read_reg(ArmReg::R0).unwrap(), 123);
        assert_eq!(
            window_callback(&process, &mut cpu, pc).unwrap(),
            Some(0x11000)
        );
        assert_eq!(cpu.read_reg(ArmReg::R0).unwrap(), 456);
        assert_eq!(cpu.read_reg(ArmReg::Lr).unwrap(), 0x11100);
        assert!(cpu.check_guest_access(pc, 4, Prot::EXEC).is_err());
    }

    #[test]
    fn map_simple_image() {
        let img = LoadedImage {
            source_path: "test".into(),
            machine: pocket_pe::machine::ARM,
            subsystem: pocket_pe::subsystem::WINDOWS_CE_GUI,
            subsystem_version: (4, 0),
            ce_entry_thumb: None,
            image_base: 0x10000,
            stack_reserve: 0x10000,
            size_of_image: 0x2000,
            entry_point: 0x1000,
            sections: vec![LoadedSection {
                name: ".text".into(),
                virtual_address: 0x1000,
                virtual_size: 0x800,
                characteristics: 0x6000_0020,
                data: vec![0u8; 0x800],
            }],
            imports: vec![],
            exports: IndexMap::new(),
            resources: vec![],
            managed_runtime: None,
        };
        let mut cpu = StubCpu::new();
        let p = Process::map_into(img, &mut cpu, &|_, _| None, &NullDispatcher).unwrap();
        assert_eq!(p.image.entry_va(), 0x11000);
        // The process must boot with `LR` pointing at the synthetic
        // exit trampoline so the run loop can detect a clean
        // return-from-main and shut down without the spurious
        // "guest jumped to 0x00000000" loader error.
        assert_eq!(
            cpu.read_reg(pocket_cpu::regs::ArmReg::Lr).unwrap(),
            PROCESS_EXIT_TRAMPOLINE_VA
        );
        // The kernel-trap page (`0xF000_0000..0xF000_FFFF`) must be
        // mapped read-only. Probing inside the trampoline page is
        // enough to assert the page is present.
        let _ = cpu
            .read_mem(PROCESS_EXIT_TRAMPOLINE_VA, 4)
            .expect("kernel trap page must be mapped");
    }
}

#[derive(Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct MsgQueue {
    pub name: Option<String>,
    pub max_messages: u32,
    pub max_message_size: u32,
    pub read_access: bool,
    pub messages: VecDeque<Vec<u8>>,
}

/// State for a Windows CE semaphore.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct SemaphoreObject {
    pub count: u32,
    pub max_count: u32,
}

impl Drop for KernelState {
    fn drop(&mut self) {
        let gate = self.object_handles.execution_gate();
        let _guard = gate.lock().unwrap_or_else(|e| e.into_inner());
        if self.process_exit_code.is_none() {
            self.record_process_exit(0xc0000001);
        }
        for (handle, _) in self.object_handles.owned() {
            if let Some((object, last)) = self.object_handles.close(handle) {
                self.clean_object(object, last);
            }
        }
        self.release_console_window();
        self.vfs.close_all();
        self.internet.close_all_response_files(&mut self.vfs);
        self.internet.close_all();
    }
}

/// Synchronous dialog calls belong to the calling thread, not the process.
#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct DialogCallbackState {
    pub frame: Option<GuestCallFrame>,
    pub hwnd: u32,
    pub stack: Vec<(GuestCallFrame, u32)>,
    pub defaults: Vec<(usize, u32, GuestCallFrame)>,
}

#[cfg(test)]
mod standalone_egl_tests {
    use super::*;
    #[test]
    fn winsock_exports_keep_distinct_ordinal_spaces() {
        let thunk = |dll: &str, thunk_va| Thunk {
            dll: dll.into(),
            binding: ImportBinding::Ordinal(4),
            friendly_name: None,
            thunk_va,
            iat_va: 0,
        };
        let exports = build_dynamic_exports(&[
            thunk("WINSOCK.dll", 0x70000080),
            thunk("ws2.dll", 0x700000a0),
        ]);
        assert_eq!(exports[&WINSOCK_MODULE_HANDLE]["#4"], 0x70000080);
        assert_eq!(exports[&WS2_MODULE_HANDLE]["#4"], 0x700000a0);
    }

    #[test]
    fn egl_dynamic_exports_have_their_own_module_identity() {
        let thunk = Thunk {
            dll: "libEGL.dll".into(),
            binding: ImportBinding::Name("eglGetDisplay".into()),
            friendly_name: Some("eglGetDisplay".into()),
            thunk_va: 0x70000080,
            iat_va: 0,
        };
        let exports = build_dynamic_exports(&[thunk]);
        assert_eq!(exports[&EGL_MODULE_HANDLE]["eglGetDisplay"], 0x70000080);
        assert!(!exports.contains_key(&GLES_CM_MODULE_HANDLE));
        assert!(!exports.contains_key(&GLES_CL_MODULE_HANDLE));
    }
}

#[cfg(test)]
mod virtual_query_free_gap_tests {
    use super::*;

    #[test]
    fn free_query_after_full_reservation_can_reserve_the_next_block() {
        let mut heap = Heap::new(0x0100_0000, 0x0020_0000);
        let first = heap.virtual_alloc(0, 0x10000, true, true).unwrap();
        assert_eq!(first, HOST_VIRTUAL_BASE);
        let query = heap.query_virtual(first + 0x10000).unwrap();
        assert_eq!(query[0], first + 0x10000);
        assert_eq!(query[1], 0);
        assert_eq!(query[4], 0x10000);
        assert_eq!(query[3], HOST_VIRTUAL_END - query[0]);
        // The guest CRT uses BaseAddress returned by VirtualQuery as the next
        // preferred VirtualAlloc address. It must not point back into `first`.
        assert_eq!(
            heap.virtual_alloc(query[0], 0x10000, true, true),
            Some(first + 0x10000)
        );
        assert_eq!(heap.query_virtual(first).unwrap()[4], 0x1000);
    }

    #[test]
    fn free_query_rounds_to_page_and_stops_before_next_live_reservation() {
        let mut heap = Heap::new(0x0100_0000, 0x0020_0000);
        let first = heap.virtual_alloc(0, 0x10000, true, false).unwrap();
        let next = heap
            .virtual_alloc(first + 0x30000, 0x10000, true, false)
            .unwrap();
        let query = heap.query_virtual(first + 0x1107b).unwrap();
        assert_eq!(query, [first + 0x11000, 0, 0, 0x1f000, 0x10000, 0, 0]);
        assert_eq!(query[0] + query[3], next);
        assert!(heap.virtual_free(first, 0, true));
        assert_eq!(
            heap.query_virtual(first).unwrap(),
            [first, 0, 0, 0x30000, 0x10000, 0, 0]
        );
        assert!(heap.query_virtual(HOST_VIRTUAL_END).is_none());
    }
}
