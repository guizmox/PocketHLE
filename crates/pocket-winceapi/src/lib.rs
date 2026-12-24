#![allow(clippy::chunks_exact_to_as_chunks)]
//! High-level emulation of WinCE / Windows Mobile system DLLs.
//!
//! Each emulated DLL has its own submodule:
//!
//! * [`coredll`] — the catch-all kernel/runtime DLL. Imported almost
//!   exclusively by ordinal, so we ship a JSON ordinal map (see
//!   `data/coredll-ordinals.json`).
//! * [`aygshell`] — Pocket PC shell extensions (`SHFullScreen`,
//!   `SHCreateMenuBar`).
//! * [`gx`] — GAPI (Game API) for direct framebuffer access.
//! * [`hss`] — Hekkus Sound System (popular freeware audio engine
//!   bundled with many Pocket PC games).
//!
//! All four are dispatched through a single [`WinCeDispatcher`] that
//! implements [`pocket_kernel::Dispatcher`].
//!
//! Bundled third-party middleware in `IGNORED_DLLS` uses its native guest
//! DLL when supplied. The old generic fallback remains only when that DLL
//! is absent, for compatibility with incomplete distributions.

mod accelerators;
mod acm;
pub mod aygshell;
#[cfg(test)]
mod backlight_tests;
mod bluetooth;
mod camera;
mod ce_api_sets;
mod ce_app_events;
mod ce_crypto;
pub mod startup_trace;
pub use ce_crypto::des_ecb;
mod ce_database;
mod ce_debug;
mod ce_devices;
mod ce_exceptions;
mod ce_file_changes;
mod ce_fonts;
mod ce_indirect;
#[cfg(all(test, feature = "unicorn-tests"))]
mod ce_native_tests;
mod ce_notify;
mod ce_phonebook;
mod ce_services;
mod ce_shortcut;
pub use coredll::resolve_ce_shortcut;
mod ce_sip;
pub mod commctrl;
mod copilot;
pub mod coredll;
mod crt_ansi;
mod crt_integer;
pub mod d3dm;
mod datetime;
mod dc_state;
pub mod ddraw;
mod dialog_keys;
mod directshow;
pub use directshow::{
    capture_snapshot_media_balance, capture_snapshot_media_events, restore_snapshot_media_balance,
    restore_snapshot_media_events, MediaBalanceSnapshot, MediaEventSnapshot,
};
mod property_sheets;
mod toolhelp;
pub use directshow::{
    system_media_command, system_media_status, SystemMediaCommand, SystemMediaInput,
    SystemMediaStatus,
};
mod callback_unwind;
pub mod dlgtemplate;
pub mod game_dlls;
pub mod gles;
pub mod gles2;
pub mod gles_exports;
mod gps;
mod guest_callbacks;
mod guest_memory;
pub mod gx;
pub mod hss;
mod htcsensor;
mod imgdecmp;
mod iphlpapi;
mod legacy_services;
#[cfg(feature = "video-static")]
pub mod media_static;
mod mfc;
mod msxml;
mod native_com;
mod number_format;
pub mod ole32;
mod ole_automation;
mod ole_bind;
mod ole_error;
mod ole_guid;
mod ole_medium;
mod ole_stream;
mod ole_variant;
pub mod ordinals;
mod pal;
mod pms_sms;
pub use pms_sms::restore_sms_imports;
pub mod recording_encoder;
mod scroll;
mod sdl;
mod security;
mod serial;
mod shell;
mod shell_document;
mod shell_keyboard;
mod vibration;
mod wave_alias;
mod wavein;
mod web_browser;
mod window_enable;
mod window_update;
mod wininet;
mod ws2;
mod zlib;

use std::collections::HashMap;
use std::io::Write;

use pocket_cpu::{regs::ArmReg, Cpu};
use pocket_kernel::{DispatchOutcome, Dispatcher, KernelError, KernelState, Thunk};
use pocket_pe::ImportBinding;

/// Convert an ordinal-only import to a friendly name where possible.
pub fn resolve_ordinal(dll: &str, ordinal: u16) -> Option<String> {
    ordinals::lookup(dll, ordinal)
}

pub fn resolve_ordinal_for_arch(dll: &str, ordinal: u16, arch: pocket_cpu::Arch) -> Option<String> {
    ordinals::lookup_for_arch(dll, ordinal, arch)
}

/// Compatibility replies for absent middleware. Explicit handlers and native
/// libraries take precedence. Only numeric DLL versions share a fallback.
struct IgnoredDll {
    /// Lower-case prefix matched against the import's DLL name.
    prefix: &'static str,
    returns: u32,
    /// Entry points that have to answer something else. Keep this to
    /// the values a game actually gates its start-up on — if a call is
    /// worth more than a constant, the library wants real emulation
    /// rather than an entry here.
    overrides: &'static [(&'static str, u32)],
}

impl IgnoredDll {
    fn value_for(&self, name: &str) -> u32 {
        self.overrides
            .iter()
            .find(|(n, _)| *n == name)
            .map_or(self.returns, |(_, v)| *v)
    }
}

const IGNORED_DLLS: &[IgnoredDll] = &[IgnoredDll {
    // FMOD CE, the audio middleware Xtrakt links against.
    prefix: "fmodce",
    returns: 0,
    overrides: &[
        ("FSOUND_Init", 1),
        // Xtrakt opens `Create_FmodSoundDevice` with
        //
        //     if (FSOUND_GetVersion() < 3.75f) -> "incompatible version"
        //
        // and a failure there fails the whole start-up ("Failed to
        // initialize game."). FMOD returns the version as a `float`, and
        // WinCE ARM is soft-float, so the bit pattern travels back in r0
        // and the guest feeds it straight into coredll's `__lts` against
        // the literal — hence the float encoding of 3.75 rather than the
        // integer.
        ("FSOUND_GetVersion", 0x4070_0000),
    ],
}];

fn ignored_dll(dll: &str) -> Option<&'static IgnoredDll> {
    let dll = dll.to_ascii_lowercase();
    let stem = dll.strip_suffix(".dll")?;
    IGNORED_DLLS.iter().find(|i| {
        stem.strip_prefix(i.prefix).is_some_and(|version| {
            version.is_empty()
                || version
                    .split('.')
                    .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
        })
    })
}

/// Handler installed for every import from an [`IgnoredDll`]. It
/// re-derives the answer from the thunk rather than capturing it,
/// because a [`Handler`] is a plain `fn` pointer with nothing to
/// capture into; the table is three entries long, so the scan costs
/// nothing next to the dispatch itself.
fn ignored_dll_stub(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let value =
        ignored_dll(&ctx.thunk.dll).map_or(0, |i| i.value_for(import_name(ctx.thunk).as_ref()));
    Ok(DispatchOutcome::ReturnedR0(value))
}

/// The name an import is dispatched under: the friendly name if the
/// loader resolved one, else the imported name, else `ord:N`.
fn import_name(thunk: &Thunk) -> std::borrow::Cow<'_, str> {
    match (&thunk.binding, &thunk.friendly_name) {
        (_, Some(n)) => n.as_str().into(),
        (ImportBinding::Name(n), _) => n.as_str().into(),
        (ImportBinding::Ordinal(o), _) => format!("ord:{o}").into(),
    }
}

/// Per-call context passed to handler functions.
pub struct CallCtx<'a> {
    pub cpu: &'a mut dyn Cpu,
    pub thunk: &'a Thunk,
    pub kernel: &'a mut KernelState,
}

impl<'a> CallCtx<'a> {
    pub fn arg_u32(&mut self, idx: u8) -> Result<u32, KernelError> {
        use pocket_cpu::regs::ArmReg::*;
        let reg = match idx {
            0 => R0,
            1 => R1,
            2 => R2,
            3 => R3,
            _ => {
                // Fetch from the stack at [sp + (idx-4)*4]. Use the
                // stack-buffer `read_u32_le` helper so we don't pay
                // for a 4-byte `Vec<u8>` allocation on every stack
                // arg load — `wsprintfW` and friends pull all of
                // their varargs through this path on every call.
                let sp = self.cpu.read_reg(pocket_cpu::regs::ArmReg::Sp)?;
                let off = sp + self.cpu.stack_arg_offset() + (idx - 4) as u32 * 4;
                let value = self.cpu.read_u32_le(off)?;
                return Ok(value);
            }
        };
        Ok(self.cpu.read_reg(reg)?)
    }
}

/// Function pointer for a host-side handler.
pub type Handler = fn(&mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError>;

/// A missing-dispatch event; arguments are captured before the return convention changes them.
pub struct UnimplementedApiCall<'a> {
    pub dll: &'a str,
    pub api: std::borrow::Cow<'a, str>,
    pub thunk_va: u32,
    pub args: [u32; 4],
    pub caller: u32,
    pub process_id: u32,
    pub thread_id: usize,
    pub halts: bool,
}
/// Optional targeted reporting, independent of the verbose all-API trace.
pub trait UnimplementedApiSink: Send {
    fn enabled(&self) -> bool;
    fn record(&mut self, call: UnimplementedApiCall<'_>);
}

type CallFilter = fn(&mut CallCtx<'_>, &str) -> Result<bool, KernelError>;

/// Top-level dispatcher that owns per-DLL handler tables.
pub struct WinCeDispatcher {
    /// Key is `(dll_lowercased, friendly_name)`.
    by_name: HashMap<(String, String), Handler>,
    /// Image-owned export metadata is shared with the loader and child processes.
    system_ordinals: std::sync::Arc<HashMap<String, HashMap<u16, String>>>,
    /// Names that have been registered as constant-returning stubs.
    /// The kernel queries this at load time and patches the IAT with
    /// a `mov r0, #imm; bx lr` native thunk for matching imports,
    /// removing the dispatcher round-trip entirely. Populated
    /// alongside `by_name` via [`Self::register_constant`].
    by_name_constant: HashMap<(String, String), u32>,
    /// Per-thunk lookup cache populated lazily on the first dispatch
    /// for that thunk. The hot path (which can fire ~10k times a
    /// second during a JumpyBall frame) used to recompute the
    /// lowercased DLL string and a `(String, String)` key on every
    /// call; now it hashes the address and compares cached import metadata.
    ///
    /// `None` means the name was looked up but no handler was
    /// registered — we cache the negative result too so we don't pay
    /// the string-allocation cost on every unimplemented call either.
    by_thunk_va: HashMap<u32, (Thunk, Option<Handler>)>,
    /// If `true`, an unimplemented call halts the emulator instead of
    /// returning 0. Useful for the Linux CLI tracing run.
    pub halt_on_unimplemented: bool,
    call_filter: Option<CallFilter>,
    /// Optional JSON-lines sink. One record per dispatched call.
    trace_sink: Option<Box<dyn Write + Send>>,
    unimplemented_sink: Option<Box<dyn UnimplementedApiSink>>,
    dependency_notice: Option<Box<dyn FnMut(String) + Send>>,
    dependency_reported: std::collections::HashSet<String>,
    /// Host scheduling policy, not guest snapshot state. A resumed thread must
    /// dispatch at least one API before another expired quantum can preempt it.
    last_api_thread: Option<usize>,
}

impl Default for WinCeDispatcher {
    fn default() -> Self {
        Self::new()
    }
}

impl WinCeDispatcher {
    pub fn new() -> Self {
        gles::reset_for_session();
        Self::capability_registry()
    }

    /// Build the actual handler registry without resetting a running GPU session.
    pub fn capability_registry() -> Self {
        let mut d = Self {
            by_name: HashMap::new(),
            system_ordinals: Default::default(),
            by_name_constant: HashMap::new(),
            by_thunk_va: HashMap::new(),
            halt_on_unimplemented: false,
            call_filter: None,
            trace_sink: None,
            unimplemented_sink: None,
            dependency_notice: None,
            dependency_reported: Default::default(),
            last_api_thread: None,
        };
        coredll::register(&mut d);
        acm::register(&mut d);
        mfc::register(&mut d);
        bluetooth::register(&mut d);
        pms_sms::register(&mut d);
        vibration::register(&mut d);
        wininet::register(&mut d);
        ce_phonebook::register(&mut d);
        ce_shortcut::register(&mut d);
        ce_fonts::register(&mut d);
        ce_crypto::register(&mut d);
        property_sheets::register(&mut d);
        security::register(&mut d);
        iphlpapi::register(&mut d);
        ce_database::register(&mut d);
        ce_notify::register(&mut d);
        guest_callbacks::register(&mut d);
        native_com::register(&mut d);
        ole_stream::register(&mut d);
        ole_bind::register(&mut d);
        ole_automation::register(&mut d);
        ole_error::register(&mut d);
        shell_document::register(&mut d);
        web_browser::register(&mut d);
        ole_variant::register(&mut d);
        ole_medium::register(&mut d);
        ole_guid::register(&mut d);
        window_enable::register(&mut d);
        ce_services::register(&mut d);
        ce_api_sets::register(&mut d);
        ce_app_events::register(&mut d);
        ce_file_changes::register(&mut d);
        ce_debug::register(&mut d);
        ce_devices::register(&mut d);
        ce_exceptions::register(&mut d);
        ce_indirect::register(&mut d);
        ce_sip::register(&mut d);
        ws2::register(&mut d);
        legacy_services::register(&mut d);
        d3dm::register(&mut d);
        ddraw::register(&mut d);
        aygshell::register(&mut d);
        toolhelp::register(&mut d);
        commctrl::register(&mut d);
        copilot::register(&mut d);
        scroll::register(&mut d);
        game_dlls::register(&mut d);
        gles::register(&mut d);
        gx::register(&mut d);
        hss::register(&mut d);
        htcsensor::register(&mut d);
        ole32::register(&mut d);
        msxml::register(&mut d);
        for dll in [
            "coredll.dll",
            "ws2.dll",
            "winsock.dll",
            "aygshell.dll",
            "d3dm.dll",
        ] {
            for ordinal in 0..=4095u16 {
                if let Some(name) = ordinals::lookup(dll, ordinal) {
                    let source = (dll.to_string(), name);
                    if let Some(handler) = d.by_name.get(&source).copied() {
                        for alias in [format!("ord:{ordinal}"), format!("#{ordinal}")] {
                            let key = (dll.to_string(), alias);
                            d.by_name.insert(key.clone(), handler);
                            if let Some(value) = d.by_name_constant.get(&source).copied() {
                                d.by_name_constant.insert(key, value);
                            }
                        }
                    }
                }
            }
        }
        d
    }

    /// Limit API calls in an isolated setup process.
    pub fn set_call_filter(&mut self, filter: CallFilter) {
        self.call_filter = Some(filter);
    }

    /// Only frontends launching PocketPC games enable user-facing diagnostics.
    pub fn set_dependency_notice(&mut self, sink: Box<dyn FnMut(String) + Send>) {
        self.dependency_notice = Some(sink);
        self.dependency_reported.clear();
    }

    pub fn set_system_ordinals(
        &mut self,
        tables: std::sync::Arc<HashMap<String, HashMap<u16, String>>>,
    ) {
        self.by_name.retain(|(dll, name), _| {
            !tables.contains_key(dll) || !(name.starts_with("ord:") || name.starts_with('#'))
        });
        self.by_name_constant.retain(|(dll, name), _| {
            !tables.contains_key(dll) || !(name.starts_with("ord:") || name.starts_with('#'))
        });
        self.system_ordinals = tables;
        self.by_thunk_va.clear();
    }

    fn profile_import_name(&self, thunk: &Thunk) -> String {
        let ordinal = match &thunk.binding {
            ImportBinding::Ordinal(ordinal) => Some(*ordinal),
            ImportBinding::Name(name) => name
                .strip_prefix("ord:")
                .or_else(|| name.strip_prefix('#'))
                .and_then(|n| n.parse().ok()),
        };
        if let (Some(ordinal), Some(table)) = (
            ordinal,
            self.system_ordinals.get(&thunk.dll.to_ascii_lowercase()),
        ) {
            return table
                .get(&ordinal)
                .cloned()
                .unwrap_or_else(|| format!("ord:{ordinal}"));
        }
        import_name(thunk).into_owned()
    }

    /// Query the same registered handlers and ordinal resolution as dispatch.
    /// Blanket ignored-library fallbacks are deliberately not implementations.
    pub fn supports_import(&self, dll: &str, binding: &ImportBinding) -> bool {
        self.supports_import_for_arch(dll, binding, pocket_cpu::Arch::Arm)
    }

    pub fn supports_import_for_arch(
        &self,
        dll: &str,
        binding: &ImportBinding,
        arch: pocket_cpu::Arch,
    ) -> bool {
        let thunk = Thunk {
            thunk_va: 0,
            iat_va: 0,
            dll: dll.to_owned(),
            binding: binding.clone(),
            friendly_name: match binding {
                ImportBinding::Ordinal(o) => resolve_ordinal_for_arch(dll, *o, arch),
                _ => None,
            },
        };
        self.by_name
            .contains_key(&(dll.to_ascii_lowercase(), self.profile_import_name(&thunk)))
    }

    pub fn register_handler(&mut self, dll: &str, name: &str, handler: Handler) {
        let key = (dll.to_ascii_lowercase(), name.to_string());
        self.by_name.insert(key.clone(), handler);
        // A new handler shadows any prior constant-return
        // registration for the same (dll, name).
        self.by_name_constant.remove(&key);
        // Names are registered up-front, before any thunk has fired,
        // so the per-thunk cache is always empty here. Clearing it
        // anyway keeps the invariant honest if a future caller decides
        // to register handlers post-warmup.
        self.by_thunk_va.clear();
    }

    /// Like [`Self::register_handler`], but also marks this import
    /// as a pure constant-return stub. The kernel loader will then
    /// patch the IAT with a `mov r0, #imm; bx lr` thunk that runs
    /// inside the JIT without any callback. The handler itself is
    /// still registered as a fallback in case the import is somehow
    /// reached through a path that bypassed the native thunk (e.g.
    /// runtime `GetProcAddress`).
    pub fn register_constant(&mut self, dll: &str, name: &str, value: u32, handler: Handler) {
        let key = (dll.to_ascii_lowercase(), name.to_string());
        self.by_name.insert(key.clone(), handler);
        self.by_name_constant.insert(key, value);
        self.by_thunk_va.clear();
    }

    pub fn registered_count(&self) -> usize {
        self.by_name.len()
    }

    /// Iterate every (dll, name) pair currently registered.
    pub fn registered_iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.by_name.keys().map(|(d, n)| (d.as_str(), n.as_str()))
    }

    /// Enable JSON-lines tracing. Each dispatched call writes one
    /// record with the form
    /// `{"dll": "...", "name": "...", "args": [r0, r1, r2, r3], "ret": <u32>, "status": "ok"|"unimplemented"|"halt", "caller": <u32>}`.
    ///
    /// `caller` is the guest return address with the Thumb bit
    /// cleared, which is what makes a trace answer "which of the
    /// game's functions is this?" rather than just "what did it call?".
    pub fn set_trace_sink(&mut self, sink: Box<dyn Write + Send>) {
        self.trace_sink = Some(sink);
    }

    pub fn set_unimplemented_api_sink(&mut self, sink: Box<dyn UnimplementedApiSink>) {
        self.unimplemented_sink = Some(sink);
    }

    /// Resolve `thunk` to a handler, populating [`Self::by_thunk_va`]
    /// on the first call. Subsequent calls for the same `thunk_va`
    /// hit the cache without allocating; changed imports at reused addresses
    /// replace their cache entry.
    fn resolve_handler(&mut self, thunk: &Thunk) -> Option<Handler> {
        if let Some((source, cached)) = self.by_thunk_va.get(&thunk.thunk_va) {
            // Module slots are reusable: a new DLL may bind another API at
            // the same address. Compare metadata without allocating on hits.
            if source.dll == thunk.dll
                && source.binding == thunk.binding
                && source.friendly_name == thunk.friendly_name
            {
                return *cached;
            }
        }
        let dll_key = thunk.dll.to_ascii_lowercase();
        // The HashMap key is `(String, String)`, so we still have to
        // build owned strings for the lookup itself — but we only do
        // it once per unique thunk_va, not once per call.
        let key = (dll_key, self.profile_import_name(thunk));
        let resolved = self
            .by_name
            .get(&key)
            .copied()
            // An explicit handler wins: a library can be ignored
            // wholesale and still have one or two entry points we
            // decided to emulate properly.
            .or_else(|| ignored_dll(&thunk.dll).map(|_| ignored_dll_stub as Handler));
        self.by_thunk_va
            .insert(thunk.thunk_va, (thunk.clone(), resolved));
        resolved
    }
}

impl Dispatcher for WinCeDispatcher {
    fn finish_presentation(
        &mut self,
        cpu: &mut dyn Cpu,
        kernel: &mut KernelState,
    ) -> Result<(), KernelError> {
        directshow::finish_presentation(cpu, kernel)
    }

    fn schedule_cpu_slice(
        &mut self,
        cpu: &mut dyn Cpu,
        kernel: &mut KernelState,
    ) -> Result<Option<u32>, KernelError> {
        let owner = kernel.current_thread;
        let result = coredll::schedule_cpu_quantum(cpu, kernel);
        if owner != kernel.current_thread {
            self.last_api_thread = None;
        }
        result
    }

    fn schedule_idle(
        &mut self,
        cpu: &mut dyn Cpu,
        kernel: &mut KernelState,
    ) -> Result<DispatchOutcome, KernelError> {
        let thunk = Thunk {
            thunk_va: pocket_kernel::THREAD_SCHEDULER_IDLE_VA,
            iat_va: 0,
            dll: "coredll.dll".into(),
            binding: ImportBinding::Name("scheduler".into()),
            friendly_name: None,
        };
        kernel.sync_transferred_handles();
        let owner = kernel.current_thread;
        let result = coredll::schedule_idle(&mut CallCtx {
            cpu,
            kernel,
            thunk: &thunk,
        });
        if owner != kernel.current_thread {
            self.last_api_thread = None;
        }
        result
    }

    fn constant_for(&self, thunk: &Thunk) -> Option<u32> {
        // Look up the explicit constants registry populated by
        // `register_constant`. We deliberately do *not* compare
        // handler function pointers — the Rust compiler may merge
        // multiple identical-body fns into one address, so e.g.
        // `zero_returning` and `null_returning` could appear equal
        // in release builds. An explicit table sidesteps that.
        let dll_key = thunk.dll.to_ascii_lowercase();
        self.by_name_constant
            .get(&(dll_key, self.profile_import_name(thunk)))
            .copied()
        // Ignored libraries deliberately stay out of this. Answering
        // here would let the loader patch the IAT with a native
        // `mov r0, #imm; bx lr` and the calls would never reach the
        // dispatcher — but a library we have not implemented is exactly
        // the one whose calls we want to see in `--trace` when the game
        // stops at the next thing.
    }

    fn dynamic_names(&self, dll: &str) -> Vec<String> {
        let dll_key = dll.to_ascii_lowercase();
        if dll_key == "libglesv2.dll" {
            return gles2::EXPORTS
                .iter()
                .map(|name| (*name).to_string())
                .collect();
        }
        let mut names: Vec<String> = self
            .by_name
            .keys()
            .filter(|(registered_dll, _)| registered_dll == &dll_key)
            .map(|(_, name)| name.clone())
            .collect();
        if let Some(table) = self.system_ordinals.get(&dll_key) {
            for (&ordinal, name) in table {
                // The virtual socket module only exposes callable HLE APIs.
                // PE names also include data and unimplemented providers.
                if dll_key == "ws2.dll"
                    && !self.by_name.contains_key(&(dll_key.clone(), name.clone()))
                {
                    continue;
                }
                names.extend([
                    name.clone(),
                    format!("ord:{ordinal}"),
                    format!("#{ordinal}"),
                ]);
            }
        } else if dll_key == "coredll.dll"
            || dll_key == "aygshell.dll"
            || dll_key == "ws2.dll"
            || dll_key == "winsock.dll"
            || pocket_gles::ordinals::is_gles_dll(&dll_key)
        {
            for ordinal in 0..=4095u16 {
                if ordinals::lookup(&dll_key, ordinal).is_some() {
                    names.push(format!("ord:{ordinal}"));
                    names.push(format!("#{ordinal}"));
                }
            }
        }
        // A GLES DLL exports every name in its ordinal table, whether or
        // not we implement it. `GetProcAddress` returning non-null for
        // an unimplemented entry point is what we want: the guest gets a
        // thunk, and the call is logged when it fires instead of the
        // guest silently taking a "driver too old" fallback path.
        if pocket_gles::ordinals::is_gles_dll(&dll_key) {
            names.extend(pocket_gles::ordinals::names_for(&dll_key));
        }
        names.sort();
        names.dedup();
        names
    }

    fn attach_static_imports(
        &mut self,
        cpu: &mut dyn Cpu,
        kernel: &mut KernelState,
    ) -> Result<Option<u32>, KernelError> {
        let next = coredll::attach_static_imports(cpu, kernel, false)?;
        if next.is_none() {
            mfc::bind_data_imports(cpu, kernel)?;
        }
        Ok(next)
    }

    fn continue_static_attach(
        &mut self,
        cpu: &mut dyn Cpu,
        kernel: &mut KernelState,
    ) -> Result<Option<u32>, KernelError> {
        let next = coredll::attach_static_imports(cpu, kernel, true)?;
        if next.is_none() {
            mfc::bind_data_imports(cpu, kernel)?;
        }
        Ok(next)
    }

    fn handle_guest_access(
        &mut self,
        cpu: &mut dyn Cpu,
        state: &mut KernelState,
        address: u32,
        access: pocket_cpu::GuestAccess,
    ) -> Result<Option<u32>, KernelError> {
        ce_exceptions::handle_guest_access(cpu, state, address, access)
    }

    fn dispatch(
        &mut self,
        cpu: &mut dyn Cpu,
        thunk: &Thunk,
        kernel: &mut KernelState,
    ) -> Result<DispatchOutcome, KernelError> {
        kernel.reclaim_finished_stacks(cpu)?;
        kernel.sync_transferred_handles();
        let had_turn =
            self.last_api_thread.replace(kernel.current_thread) == Some(kernel.current_thread);
        if had_turn {
            if let Some(outcome) = coredll::wake_due_worker(&mut CallCtx { cpu, thunk, kernel })? {
                return Ok(outcome);
            }
        }
        let adjusted;
        let thunk = if cpu.arch() == pocket_cpu::Arch::Mips
            && thunk.dll.eq_ignore_ascii_case("coredll.dll")
        {
            let ordinal = match &thunk.binding {
                ImportBinding::Ordinal(o) if thunk.friendly_name.is_none() => Some(*o),
                ImportBinding::Ordinal(_) => None,
                ImportBinding::Name(n) => n
                    .strip_prefix("ord:")
                    .or_else(|| n.strip_prefix('#'))
                    .and_then(|s| s.parse().ok()),
            };
            if let Some(ordinal) = ordinal.filter(|o| (2000..=2053).contains(o)) {
                adjusted = Thunk {
                    friendly_name: resolve_ordinal_for_arch(&thunk.dll, ordinal, cpu.arch()),
                    ..thunk.clone()
                };
                &adjusted
            } else {
                thunk
            }
        } else {
            thunk
        };
        let programmable_handler = gles2::handler(thunk);
        if let Some(filter) = self.call_filter {
            let name = import_name(thunk);
            if !filter(&mut CallCtx { cpu, thunk, kernel }, &name)? {
                return Err(KernelError::Dispatch(format!(
                    "CAB setup cannot call {}!{name}",
                    thunk.dll
                )));
            }
        }
        let handler_opt = if programmable_handler.is_some() {
            programmable_handler
        } else if coredll::native_import_preferred(kernel, thunk) {
            Some(coredll::native_import as Handler)
        } else {
            self.resolve_handler(thunk).or_else(|| {
                let native_dsa = kernel.ce_version.is_some()
                    && thunk.dll.eq_ignore_ascii_case("commctrl.dll")
                    && commctrl::native_dsa(&self.profile_import_name(thunk))
                    && (kernel.module_by_name(&thunk.dll).is_some()
                        || kernel.find_module_file(&thunk.dll).is_some());
                if native_dsa {
                    Some(coredll::native_dsa_import as Handler)
                } else {
                    coredll::native_import_available(kernel, thunk)
                        .then_some(coredll::native_import as Handler)
                }
            })
        };
        let fallback = programmable_handler.is_none()
            && thunk
                .dll
                .get(..6)
                .is_some_and(|s| s.eq_ignore_ascii_case("fmodce"))
            && ignored_dll(&thunk.dll).is_some()
            && !self.by_name.contains_key(&(
                thunk.dll.to_ascii_lowercase(),
                self.profile_import_name(thunk),
            ));
        let native_middleware = fallback && coredll::native_import_available(kernel, thunk);
        let handler_opt = if native_middleware {
            Some(coredll::native_import as Handler)
        } else {
            handler_opt
        };
        let report_missing = handler_opt.is_none()
            && self
                .unimplemented_sink
                .as_ref()
                .map(|sink| sink.enabled())
                .unwrap_or(false);

        // Capture args before the handler may mutate them. Skip the
        // four register reads entirely when nothing is going to log
        // them — these reads aren't free in the unicorn backend.
        let args = if self.trace_sink.is_some() || report_missing {
            [
                cpu.read_reg(ArmReg::R0).unwrap_or(0),
                cpu.read_reg(ArmReg::R1).unwrap_or(0),
                cpu.read_reg(ArmReg::R2).unwrap_or(0),
                cpu.read_reg(ArmReg::R3).unwrap_or(0),
            ]
        } else {
            [0; 4]
        };

        // Where in the guest this call came from. Two identical calls
        // are indistinguishable in a trace without it, which makes a
        // 250k-line log almost useless for the question that matters
        // most — *which* of the game's own functions is running. The
        // low bit is the Thumb flag rather than part of the address,
        // so clear it to get something that lines up with a disassembly.
        let caller = if self.trace_sink.is_some() || report_missing {
            cpu.read_reg(ArmReg::Lr).unwrap_or(0) & !1
        } else {
            0
        };

        let outcome = if let Some(handler) = handler_opt {
            if log::log_enabled!(log::Level::Trace) {
                log::trace!("call {}", thunk.label());
            }
            let mut ctx = CallCtx { cpu, thunk, kernel };
            ctx.kernel.sync_device_settings();
            coredll::system_sound::service_pending(ctx.kernel);
            if let Some(outcome) = coredll::console::service_input(&mut ctx)? {
                return Ok(outcome);
            }

            if programmable_handler.is_none()
                && gles::needs_thread_switch(ctx.kernel.current_thread)
                && ["libgles_cm.dll", "libgles_cl.dll", "libegl.dll"]
                    .iter()
                    .any(|dll| thunk.dll.eq_ignore_ascii_case(dll))
            {
                if thunk
                    .friendly_name
                    .as_deref()
                    .is_some_and(|name| name.starts_with("gl"))
                {
                    gles::enter_gl_thread(ctx.kernel.current_thread);
                } else {
                    gles::enter_thread(ctx.kernel.current_thread);
                }
            }
            let timed_send_call = coredll::send_timeout::pending_call(&ctx);
            match handler(&mut ctx) {
                Ok(o) => Ok(o),
                Err(KernelError::RuntimeException {
                    runtime,
                    cause,
                    os_error,
                    path,
                }) => mfc::raise_runtime_exception(&mut ctx, runtime, cause, os_error, &path),
                // Page-in OOM is device resource exhaustion, not a bad caller
                // pointer. Preserve it for the shared session diagnostic; a zero
                // result would hide the failure and resume partially loaded data.
                Err(error @ KernelError::Cpu(pocket_cpu::CpuError::ImageOutOfMemory { .. }))
                | Err(error @ KernelError::SharedState(_)) => Err(error),
                // C++ bridge failures cannot be converted to a valid-looking
                // null object or successful void method. Preserve the error for
                // the shared session diagnostic rather than resuming bad state.
                Err(e)
                    if mfc::owns_thunk(thunk)
                        || timed_send_call
                        || coredll::send_timeout::owns_call(&ctx)
                        || std::ptr::fn_addr_eq(
                            handler,
                            guest_callbacks::resume_wince as Handler,
                        )
                        || thunk.dll.eq_ignore_ascii_case("ole32.dll")
                        || thunk.dll.eq_ignore_ascii_case("oleaut32.dll")
                        || matches!(
                            crate::import_name(thunk).as_ref(),
                            "LoadTypeLib"
                                | "LoadTypeLibEx"
                                | "LoadRegTypeLib"
                                | "RegisterTypeLib"
                                | "DispGetIDsOfNames"
                                | "SipEnumIM"
                                | "PowerOffSystem"
                                | "SetSystemPowerState"
                        )
                        || std::ptr::fn_addr_eq(handler, coredll::close_handle as Handler)
                        || std::ptr::fn_addr_eq(handler, coredll::free_library as Handler)
                        || std::ptr::fn_addr_eq(handler, native_com::unwind as Handler)
                        || std::ptr::fn_addr_eq(handler, coredll::longjmp as Handler)
                        || std::ptr::fn_addr_eq(handler, coredll::setjmp as Handler) =>
                {
                    Err(e)
                }
                Err(e) => {
                    // A handler that hit bad guest memory shouldn't
                    // bring the whole emulator down — the game itself
                    // is the one that passed garbage. Log loudly and
                    // synthesise a 0 return so the trace still
                    // captures every call after this one.
                    log::warn!("handler {} failed: {}; returning 0", thunk.label(), e);
                    Ok(DispatchOutcome::ReturnedR0(0))
                }
            }
        } else {
            log::warn!("unimplemented call -> {}", thunk.label());
            if let Some(sink) = self.dependency_notice.as_mut() {
                let label = thunk.label();
                if self
                    .dependency_reported
                    .insert(thunk.dll.to_ascii_lowercase())
                {
                    let detail = if coredll::runtime_hle_dll(&thunk.dll) {
                        "This system API needs an implementation in PocketHLE-Reborn; do not install a system DLL.".to_owned()
                    } else {
                        let folder = kernel
                            .module_search_dirs
                            .last()
                            .map(|p| p.display().to_string())
                            .unwrap_or_default();
                        if thunk.dll.eq_ignore_ascii_case("mfcce300.dll")
                            && mfc::owns_runtime_state(kernel)
                        {
                            format!("This MFC API has no HLE implementation. A compatible WinCE runtime in {folder} can be selected at the next game launch. Active HLE and native MFC objects cannot be mixed.")
                        } else {
                            format!("No native DLL was found. You can place a compatible WinCE DLL in {folder}. Game-local DLLs take priority.")
                        }
                    };
                    sink(format!("Unavailable API: {label}\n{detail}\nThe game may not work correctly. This call has no implementation."));
                }
            }

            if thunk.dll.eq_ignore_ascii_case("mfcce300.dll") {
                Err(KernelError::Dispatch(format!(
                    "Unsupported MFC API: {}",
                    thunk.label()
                )))
            } else if self.halt_on_unimplemented {
                Ok(DispatchOutcome::Halt)
            } else {
                Ok(DispatchOutcome::Unimplemented)
            }
        };

        if matches!(
            &outcome,
            Ok(DispatchOutcome::Halt
                | DispatchOutcome::Unimplemented
                | DispatchOutcome::JumpTo(pocket_kernel::PROCESS_EXIT_TRAMPOLINE_VA))
        ) {
            startup_trace::note(format_args!(
                "{}!{} at return address {:#010x}",
                thunk.dll,
                import_name(thunk),
                cpu.read_reg(ArmReg::Lr).unwrap_or(0) & !1
            ));
        }
        if report_missing {
            if let Some(sink) = self.unimplemented_sink.as_mut() {
                sink.record(UnimplementedApiCall {
                    dll: &thunk.dll,
                    api: import_name(thunk),
                    thunk_va: thunk.thunk_va,
                    args,
                    caller,
                    process_id: kernel.object_handles.process_id(),
                    thread_id: kernel.current_thread,
                    halts: self.halt_on_unimplemented,
                });
            }
        }

        if let Some(sink) = self.trace_sink.as_mut() {
            // Trace path is cold-ish (only on `--trace`), so it's
            // fine to pay the formatting cost here.
            let dll_key = thunk.dll.to_ascii_lowercase();
            let name = import_name(thunk).into_owned();
            let (ret, status) = match &outcome {
                Ok(DispatchOutcome::ReturnedR0(v)) | Ok(DispatchOutcome::ReturnedR0R1(v, _)) => (
                    *v,
                    if native_middleware {
                        "native"
                    } else if fallback {
                        "ignored"
                    } else {
                        "ok"
                    },
                ),
                Ok(DispatchOutcome::Halt) => (0, "halt"),
                Ok(DispatchOutcome::Unimplemented) => (0, "unimplemented"),
                Ok(DispatchOutcome::JumpTo(pc)) => (*pc, "trampoline"),
                Err(_) => (0, "error"),
            };
            let line = format!(
                "{{\"dll\":\"{dll}\",\"name\":\"{n}\",\"args\":[{a0},{a1},{a2},{a3}],\"ret\":{ret},\"status\":\"{st}\",\"caller\":{caller}}}\n",
                dll = dll_key,
                n = name,
                a0 = args[0],
                a1 = args[1],
                a2 = args[2],
                a3 = args[3],
                ret = ret,
                st = status,
                caller = caller,
            );
            let _ = sink.write_all(line.as_bytes());
        }

        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dependency_capabilities_follow_handler_registration() {
        let mut dispatcher = WinCeDispatcher::capability_registry();
        let binding = ImportBinding::Name("FutureAPI".into());
        assert!(!dispatcher.supports_import("future.dll", &binding));
        dispatcher.register_handler("future.dll", "FutureAPI", ignored_dll_stub);
        assert!(dispatcher.supports_import("FUTURE.DLL", &binding));
        assert!(
            dispatcher.supports_import("coredll.dll", &ImportBinding::Name("GetLastError".into()))
        );
        assert!(!dispatcher.supports_import("unknown.dll", &ImportBinding::Ordinal(644)));
        // A blanket ignored-library fallback is not reported as an implementation.
        assert!(!dispatcher.supports_import("fmodce.dll", &binding));
    }

    #[test]
    fn dependency_notice_is_opt_in_deduplicated_and_does_not_change_execution() {
        use pocket_cpu::stub::StubCpu;
        use std::sync::{Arc, Mutex};
        let records = Arc::new(Mutex::new(Vec::new()));
        let mut dispatcher = WinCeDispatcher::capability_registry();
        let mut cpu = StubCpu::new();
        let mut kernel = crate::gx::tests::fresh_kernel();
        let missing = fake_thunk("future.dll", "MissingAPI");
        dispatcher
            .dispatch(&mut cpu, &missing, &mut kernel)
            .unwrap();
        assert!(records.lock().unwrap().is_empty());
        let sink = Arc::clone(&records);
        dispatcher
            .set_dependency_notice(Box::new(move |message| sink.lock().unwrap().push(message)));
        for name in ["MissingAPI", "AnotherMissingAPI"] {
            assert!(matches!(
                dispatcher
                    .dispatch(&mut cpu, &fake_thunk("future.dll", name), &mut kernel)
                    .unwrap(),
                DispatchOutcome::Unimplemented
            ));
        }
        assert_eq!(records.lock().unwrap().len(), 1);
        assert!(records.lock().unwrap()[0].contains("No native DLL was found"));
        dispatcher
            .dispatch(
                &mut cpu,
                &fake_thunk("coredll.dll", "GetLastError"),
                &mut kernel,
            )
            .unwrap();
        assert_eq!(records.lock().unwrap().len(), 1);
        dispatcher
            .dispatch(
                &mut cpu,
                &fake_thunk("coredll.dll", "MissingSystemAPI"),
                &mut kernel,
            )
            .unwrap();
        assert_eq!(records.lock().unwrap().len(), 2);
        assert!(records.lock().unwrap()[1].contains("do not install a system DLL"));
        dispatcher.register_handler("future.dll", "FixedAPI", ignored_dll_stub);
        dispatcher
            .dispatch(&mut cpu, &fake_thunk("future.dll", "FixedAPI"), &mut kernel)
            .unwrap();
        assert_eq!(records.lock().unwrap().len(), 2);
    }

    #[test]
    fn image_ordinals_replace_legacy_aliases_and_dynamic_exports_together() {
        let mut dispatcher = WinCeDispatcher::capability_registry();
        let legacy = (0..=4095u16)
            .find(|ordinal| {
                ordinals::lookup("coredll.dll", *ordinal).as_deref() == Some("GetTickCount")
            })
            .unwrap();
        assert!(dispatcher.supports_import("coredll.dll", &ImportBinding::Ordinal(legacy)));
        dispatcher.set_system_ordinals(std::sync::Arc::new(HashMap::from([(
            "coredll.dll".into(),
            HashMap::from([
                (legacy, "UnimplementedImageExport".into()),
                (0x7ffe, "GetTickCount".into()),
            ]),
        )])));
        for binding in [
            ImportBinding::Ordinal(legacy),
            ImportBinding::Name(format!("ord:{legacy}")),
            ImportBinding::Name(format!("#{legacy}")),
        ] {
            assert!(!dispatcher.supports_import("coredll.dll", &binding));
        }
        for binding in [
            ImportBinding::Ordinal(0x7ffe),
            ImportBinding::Name("ord:32766".into()),
            ImportBinding::Name("#32766".into()),
        ] {
            assert!(dispatcher.supports_import("coredll.dll", &binding));
        }
        let names = dispatcher.dynamic_names("coredll.dll");
        assert!(names.contains(&"ord:32766".into()));
        assert!(!names.contains(&"ord:4095".into()));
    }

    #[test]
    fn shifted_socket_exports_do_not_publish_data_or_stale_aliases() {
        let mut d = WinCeDispatcher::capability_registry();
        let ordinal = ImportBinding::Ordinal;
        assert!(d.supports_import("ws2.dll", &ordinal(52)));
        d.set_system_ordinals(std::sync::Arc::new(HashMap::from([(
            "ws2.dll".into(),
            HashMap::from([(55, "gethostname".into()), (66, "in6addr_any".into())]),
        )])));
        let names = d.dynamic_names("WS2.DLL");
        for number in [52, 55, 66] {
            let supported = number == 55;
            assert_eq!(d.supports_import("ws2.dll", &ordinal(number)), supported);
            for alias in [format!("#{number}"), format!("ord:{number}")] {
                assert_eq!(names.contains(&alias), supported);
                assert_eq!(
                    d.supports_import("ws2.dll", &ImportBinding::Name(alias)),
                    supported
                );
            }
        }
        assert!(names.contains(&"gethostname".into()));
        assert!(!names.contains(&"in6addr_any".into()));
    }

    #[test]
    fn mips_numeric_names_and_capability_queries_use_the_same_registered_handlers() {
        let d = WinCeDispatcher::capability_registry();
        for ordinal in [
            2010, 2025, 2026, 2028, 2032, 2034, 2036, 2038, 2042, 2048, 2053,
        ] {
            assert!(d.supports_import_for_arch(
                "coredll.dll",
                &ImportBinding::Ordinal(ordinal),
                pocket_cpu::Arch::Mips
            ));
        }
        assert!(d.supports_import_for_arch(
            "coredll.dll",
            &ImportBinding::Ordinal(2028),
            pocket_cpu::Arch::Arm
        ));
    }

    #[test]
    fn registers_built_in_handlers() {
        let d = WinCeDispatcher::new();
        assert!(d.registered_count() > 0);
    }

    fn fake_thunk(dll: &str, name: &str) -> Thunk {
        Thunk {
            thunk_va: 0,
            iat_va: 0,
            dll: dll.into(),
            binding: ImportBinding::Name(name.into()),
            friendly_name: Some(name.into()),
        }
    }

    #[test]
    fn targeted_missing_api_report_preserves_args_and_halt_and_skips_implemented_calls() {
        use pocket_cpu::{regs::ArmReg, stub::StubCpu, Cpu};
        use pocket_kernel::{DispatchOutcome, Dispatcher};
        use std::sync::{Arc, Mutex};
        struct Sink(Arc<Mutex<Vec<([u32; 4], u32, bool, String)>>>);
        impl super::UnimplementedApiSink for Sink {
            fn enabled(&self) -> bool {
                true
            }
            fn record(&mut self, c: super::UnimplementedApiCall<'_>) {
                self.0
                    .lock()
                    .unwrap()
                    .push((c.args, c.caller, c.halts, c.api.into_owned()));
            }
        }
        let records = Arc::new(Mutex::new(Vec::new()));
        let mut d = WinCeDispatcher::new();
        d.set_unimplemented_api_sink(Box::new(Sink(records.clone())));
        let mut cpu = StubCpu::new();
        let mut kernel = crate::gx::tests::fresh_kernel();
        for (reg, value) in [
            (ArmReg::R0, 11),
            (ArmReg::R1, 22),
            (ArmReg::R2, 33),
            (ArmReg::R3, 44),
            (ArmReg::Lr, 0x1235),
        ] {
            cpu.write_reg(reg, value).unwrap();
        }
        let missing = fake_thunk("missing.dll", "MissingTestAPI");
        assert!(matches!(
            d.dispatch(&mut cpu, &missing, &mut kernel).unwrap(),
            DispatchOutcome::Unimplemented
        ));
        d.halt_on_unimplemented = true;
        assert!(matches!(
            d.dispatch(&mut cpu, &missing, &mut kernel).unwrap(),
            DispatchOutcome::Halt
        ));
        d.dispatch(
            &mut cpu,
            &fake_thunk("coredll.dll", "GetLastError"),
            &mut kernel,
        )
        .unwrap();
        let entries = records.lock().unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(
            entries[0],
            ([11, 22, 33, 44], 0x1234, false, "MissingTestAPI".into())
        );
        assert!(entries[1].2);
    }

    #[test]
    fn imm_escape_reports_unsupported_for_the_builtin_input_context() {
        let (mut cpu, mut kernel, mut dispatcher) = crate::bluetooth::tests::setup();
        dispatcher.halt_on_unimplemented = true;
        assert_eq!(
            crate::bluetooth::tests::call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "coredll.dll",
                "ImmEscapeW",
                &[0, 0x494d_0001, 0x0800, 0],
            ),
            pocket_kernel::DispatchOutcome::ReturnedR0(0),
        );
    }

    #[test]
    fn constant_for_get_last_error_is_stateful() {
        let d = WinCeDispatcher::new();
        // `GetLastError` is stateful and must cross the dispatcher.
        let t = fake_thunk("coredll.dll", "GetLastError");
        assert_eq!(d.constant_for(&t), None);
        let setter = fake_thunk("coredll.dll", "SetLastError");
        assert_eq!(d.constant_for(&setter), None);
    }

    #[test]
    fn reused_runtime_thunk_resolves_the_new_import() {
        let mut d = WinCeDispatcher::new();
        let mut old = fake_thunk("coredll.dll", "MissingExport");
        old.thunk_va = pocket_kernel::MODULE_REGION_BASE + 0x2000;
        assert!(d.resolve_handler(&old).is_none());
        let mut replacement = fake_thunk("coredll.dll", "FreeLibrary");
        replacement.thunk_va = old.thunk_va;
        assert!(d.resolve_handler(&replacement).is_some());
        assert_eq!(d.constant_for(&replacement), None);
        assert!(d.resolve_handler(&old).is_none());
    }

    #[test]
    fn disabling_dll_thread_notifications_is_not_a_constant() {
        let d = WinCeDispatcher::new();
        // Native DLL opt-outs must update process-owned loader policy.
        let t = fake_thunk("coredll.dll", "DisableThreadLibraryCalls");
        assert_eq!(d.constant_for(&t), None);
    }

    #[test]
    fn constant_for_returns_none_for_real_handler() {
        let d = WinCeDispatcher::new();
        // `CreateFileW` does real work, not a constant return.
        let t = fake_thunk("coredll.dll", "CreateFileW");
        assert_eq!(d.constant_for(&t), None);
    }

    #[test]
    fn constant_for_returns_none_for_unknown_import() {
        let d = WinCeDispatcher::new();
        let t = fake_thunk("coredll.dll", "ThisDoesNotExist");
        assert_eq!(d.constant_for(&t), None);
    }

    /// Every dispatcher key carries the `.dll` suffix, so a CeGCC image —
    /// which writes the bare module name `COREDLL` into its import
    /// directory — would miss all of them and degrade every single import
    /// to an unimplemented stub. `pocket_pe` normalizes the name as it
    /// enters the loader; this pins the assumption that makes that
    /// necessary, so a future change to either side breaks loudly here.
    ///
    /// Each thunk needs its own `thunk_va`: `resolve_handler` memoizes on
    /// it, so reusing one address would answer the second lookup from the
    /// first one's cache entry.
    #[test]
    fn dispatcher_keys_all_carry_the_dll_suffix() {
        let mut d = WinCeDispatcher::new();
        let mut va = 0x7000_0000;
        let mut at = |dll: &str, name: &str| {
            va += 0x20;
            Thunk {
                thunk_va: va,
                ..fake_thunk(dll, name)
            }
        };
        for name in ["malloc", "MessageBoxW", "_fpreset", "_fcloseall"] {
            assert!(
                d.resolve_handler(&at("coredll.dll", name)).is_some(),
                "coredll.dll!{name} must resolve"
            );
            assert!(
                d.resolve_handler(&at("COREDLL", name)).is_none(),
                "a suffix-less \"COREDLL\" is expected to miss — pocket_pe \
                 must normalize it before it reaches the dispatcher"
            );
        }
    }

    #[test]
    fn an_ignored_library_answers_every_name_it_exports() {
        // The point of the ignore list is that we never enumerate the
        // library's exports, so a name nobody has ever heard of has to
        // resolve just like a real one.
        let mut d = WinCeDispatcher::new();
        for name in ["FSOUND_Init", "FMUSIC_LoadSongEx", "FSOUND_NeverHeardOfIt"] {
            let t = fake_thunk("fmodce.dll", name);
            assert!(
                d.resolve_handler(&t).is_some(),
                "{name} fell through to the unimplemented path"
            );
        }
    }

    #[test]
    fn the_prefix_covers_the_version_suffixed_spellings() {
        assert!(ignored_dll("FMODCE.DLL").is_some(), "match is case-blind");
        assert!(ignored_dll("fmodce370.dll").is_some());
        assert!(ignored_dll("FMODCE3.75.dll").is_some());
        for other in [
            "coredll.dll",
            "fmodce_mixer.dll",
            "fmodce37.exe",
            "fmodce..dll",
            "fmodce37x.dll",
            "fmodce.dll.bak",
        ] {
            assert!(ignored_dll(other).is_none());
        }
    }

    #[test]
    fn fmod_reports_the_version_xtrakt_gates_its_start_up_on() {
        // Xtrakt does `if (FSOUND_GetVersion() < 3.75f) -> bail`, with
        // the float arriving in r0 under the soft-float ABI. Anything
        // that is not a valid encoding of >= 3.75 fails start-up.
        let fmod = ignored_dll("fmodce.dll").expect("fmodce is on the ignore list");
        let bits = fmod.value_for("FSOUND_GetVersion");
        assert!(
            f32::from_bits(bits) >= 3.75,
            "reported {} (bits {bits:#010x})",
            f32::from_bits(bits)
        );
        assert_eq!(fmod.value_for("FSOUND_Unknown"), 0);
        assert_eq!(fmod.value_for("FMUSIC_LoadSongEx"), 0);
        assert_eq!(fmod.value_for("FSOUND_Init"), 1);
    }

    #[test]
    fn an_explicit_handler_still_beats_the_ignore_list() {
        let mut d = WinCeDispatcher::new();
        d.register_constant("fmodce.dll", "FSOUND_Init", 7, |_| {
            Ok(DispatchOutcome::ReturnedR0(7))
        });
        let t = fake_thunk("fmodce.dll", "FSOUND_Init");
        assert_eq!(d.constant_for(&t), Some(7));
        assert!(d.resolve_handler(&t).is_some());
    }
}

/// Release host media backends when a guest process is replaced or closed.
pub fn reset_media_backends() {
    gles::release_gpu();
    directshow::reset();
    wavein::reset();
}

/// Owns the host-only state of a suspended parent. Keep this guard alive
/// while its CPU is parked. A legacy same-thread child must be dropped first.
/// The guard and temporary capture access stay on the owning execution thread.
pub struct SuspendedSession {
    gles: Option<gles::SuspendedGles>,
    movies: Option<directshow::SuspendedMovies>,
    inputs: Option<wavein::SuspendedInputs>,
    tokenizer: Option<u32>,
    same_thread: std::marker::PhantomData<std::rc::Rc<()>>,
}

pub fn suspend_session() -> SuspendedSession {
    suspend_session_at(std::time::Instant::now())
}
fn suspend_session_at(at: std::time::Instant) -> SuspendedSession {
    SuspendedSession {
        gles: Some(gles::suspend()),
        movies: Some(directshow::suspend_at(at)),
        inputs: Some(wavein::suspend()),
        tokenizer: Some(coredll::suspend_tokenizer()),
        same_thread: std::marker::PhantomData,
    }
}

impl SuspendedSession {
    fn resume_at(&mut self, at: std::time::Instant) {
        if let Some(gles) = self.gles.take() {
            gles::resume(gles);
        }
        if let Some(movies) = self.movies.take() {
            directshow::resume_at(movies, at);
        }
        if let Some(inputs) = self.inputs.take() {
            wavein::resume(inputs);
        }
        if let Some(tokenizer) = self.tokenizer.take() {
            coredll::resume_tokenizer(tokenizer);
        }
    }
    /// Inspect/capture a suspended owner on its own thread, then put its native
    /// resources back even if capture panics. Media time stays frozen at `at`.
    pub fn with_current_at<T>(
        slot: &mut Option<Self>,
        at: std::time::Instant,
        f: impl FnOnce() -> T,
    ) -> T {
        if let Some(mut saved) = slot.take() {
            saved.resume_at(at);
        }
        struct Resuspend<'a>(&'a mut Option<SuspendedSession>, std::time::Instant);
        impl Drop for Resuspend<'_> {
            fn drop(&mut self) {
                *self.0 = Some(suspend_session_at(self.1));
            }
        }
        let _guard = Resuspend(slot, at);
        f()
    }
}
impl Drop for SuspendedSession {
    fn drop(&mut self) {
        self.resume_at(std::time::Instant::now());
    }
}

/// Process-local media objects; native capture devices are reopened on restore.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct MediaSnapshot {
    graphs: std::collections::HashMap<u32, directshow::GraphSnapshot>,
    inputs: wavein::InputSnapshot,
}

pub fn capture_snapshot_media(at: std::time::Instant) -> Result<MediaSnapshot, String> {
    Ok(MediaSnapshot {
        graphs: directshow::capture_graphs(at)?,
        inputs: wavein::InputSnapshot::capture()?,
    })
}

impl MediaSnapshot {
    pub fn validate_balance(&self, balance: &MediaBalanceSnapshot) -> Result<(), String> {
        directshow::validate_media_balance(balance, |id| self.graphs.contains_key(id))
    }
    pub fn validate_events(&self, events: &MediaEventSnapshot) -> Result<(), String> {
        directshow::validate_media_events(events, |id| self.graphs.contains_key(id))
    }
    pub fn restore(self, kernel: &mut pocket_kernel::KernelState) -> Result<(), String> {
        directshow::restore_graphs(self.graphs, kernel)?;
        self.inputs.restore()
    }
}

pub mod unimplemented_log;
