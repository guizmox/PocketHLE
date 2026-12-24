# Architecture and contributor contracts

Read [the documentation index](README.md) first. This file contains stable core
contracts, not a delivery log. Graphics authority and presentation are specified
in [GPU.md](GPU.md); UI policy belongs to [FRONTENDS.md](FRONTENDS.md).
The numbered contracts below retain their original numbers so references to
sections in source comments remain meaningful. Missing historical numbers are
preserved in [implementation notes](history/IMPLEMENTATION-NOTES.md#history-agents).

Quick navigation: [invariants](#1-non-negotiable-invariants),
[crate graph](#2-crate-graph), [contributor workflow](#14-working-on-this-repo),
[CPU optimizations](#always-on-execution-optimizations),
[primary references](#reference-resources). Build commands and publishing are
maintained in [Build and release](BUILD.md).

## Documentation authority and scope

Current policy summaries in this file and the domain guides take precedence over
older dated snapshots. Test counts and platform claims in implementation notes
are evidence from their original runs, not certification of the current tree.
Consult the relevant detailed note before changing an ABI, memory lifetime or
scheduler boundary; verify the source rather than copying an old delivery recipe.
Do not commit or push unless requested. Never modify game data to hide an emulator
bug. Preserve the user's unrelated changes and report exactly what was tested.

## Current presentation contract

Preserve the boundary between guest drawing and host presentation. Real
CPU/GDI writes must supersede older GPU images. The [graphics guide](GPU.md)
owns frame publication, deferred framebuffer access, synchronization and
FPS/IPS accounting.

## 1. Non-negotiable invariants

Violating any of these breaks games that currently work. They are listed
first because they are the ones most often broken by a plausible-looking
refactor.

1. **Dispatcher keys use a lower-case DLL name with the `.dll` suffix and
   preserve the symbol's case.** Handler keys look like
   `("coredll.dll", "MessageBoxW")`. Four
   independent consumers assume this: `WinCeDispatcher::resolve_handler`,
   `native_thunks::native_thunk_for`, `Dispatcher::constant_for`, and the
   hard-coded DLL list in `Process::map_into`
   (`crates/pocket-kernel/src/lib.rs`). CeGCC images write the bare
   name (`COREDLL`), so `pocket-pe` normalizes it at the loader boundary —
   see section 7.
2. **`Dispatcher::constant_for` must be deterministic per thunk.** The
   kernel calls it exactly once per import at load time and bakes the
   answer into the guest's IAT. A handler that needs to observe mutable
   state cannot be a constant.
3. **The guest entry point is entered with `WinMain` arguments already in
   registers.** The CE loader does this, so PocketHLE-Reborn does too:
   `r0 = hInstance` (`PROCESS_INSTANCE_HANDLE`), `r1 = 0`,
   `r2 = lpCmdLine`, `r3 = nCmdShow` (`SW_SHOWNORMAL`). `lpCmdLine` is
   **always a valid pointer** — empty `L""` when there are no arguments,
   never `NULL`. Games dereference it without checking.
4. **`LR` on entry is `PROCESS_EXIT_TRAMPOLINE_VA`, not 0.** When
   `mainCRTStartup` eventually returns, the CPU lands on a hooked address
   and shuts down gracefully. With `LR = 0`, every game "crashes" at
   `pc=0x00000000` after a completely successful run.
5. **Onscreen EGL publication and mapped GAPI must remain coherent.**
   A swap publishes the rendered result. Supported deferred mapped-GAPI paths
   may delay copying bytes until a real data access; never replay stale bytes
   over a newer GPU image. See the current presentation contract above.
6. **`WaitForSingleObject` must respect real event state.** Answering
   every wait with `WAIT_OBJECT_0` makes worker threads exit on their
   first iteration; Asphalt 2 3D opens its wave device and then never
   writes a single buffer. An `INFINITE` wait from a *worker* is also a
   scheduling point: it re-parks the thread at its own thunk so the call
   re-runs with its arguments intact — see §10.
7. **Worker threads never receive the window queue's synthetic traffic.**
   A worker running its own pump would dispatch forever and the thread
   that actually renders would never get the CPU back
   (the message handlers in `crates/pocket-winceapi/src/coredll.rs`).
8. **`arch_all` is deliberately disabled on `unicorn-engine`.** Enabling
   it breaks the Android NDK cross-compile on QEMU's x86 `cpuid.h`.
9. **`CreateThread` returns to its creator; it never enters the new
   thread.** Every thread parks at its entry point, `CREATE_SUSPENDED` or
   not — see §10.
10. **Publication counters are not universal FPS measurements.**
    Invalidation alone and unchanged native painting must not manufacture new
    publications. Completed presentations, publication revisions and newly
    displayed image identities are separate concepts; use the shared FPS policy.
11. **`GetClassInfoW` must distinguish registered classes from unknown
    ones.** Chopper Fight probes its private classes before `RegisterClassW`;
    a false success leaves both windows without a guest procedure and the
    framebuffer never advances. Supported built-in controls still count as
    registered.
12. **GDI queries and text output reflect the requested DC's live state.**
    `GetCurrentObject` and `GetTextColor` read `GdiState`; Chopper Fight
    queries them while painting menus, so placeholder values lose selected
    objects and text colors. Text drawn into a DIB-backed memory DC must be
    flushed into the guest bitmap before a later `BitBlt`, or its menu
    labels disappear while the textures still render.
13. **CAB install paths remain rooted at the shared app directory.** Chopper
    Fight places files only under `bin/`, `resources/`, and `manual/`; infer
    their common parent, materialize `.000` destinations before unpacking
    nested ZIPs, and resolve `..` only while it stays inside that mount.
14. **`CreateDC(NULL, …)` is the screen DC on Windows CE.** Chopper Fight
    creates a display DC when it enters gameplay; return `GDI_SCREEN_DC` for
    that request and treat its `DeleteDC` as a no-op.
15. **`WM_LBUTTONUP` clears `MK_LBUTTON` from `wParam`.** Synthetic taps follow
    the Win32 message ABI; Chopper Fight's sprite controls need the release
    edge to arrive with the button state cleared.


### Guest thread errors and keyboard repeats

Use `KernelState::set_last_error` and `last_error` for the calling thread.
Use `recorded_error` when an absent entry and a recorded zero have different
meanings. Winsock uses its own per-thread channel. DLL callbacks preserve
the presence or absence of the original error.

Route host key transitions through `hold_key` and `release_key`. A message
filter can inspect `peek_key_repeat` without consuming it. Use the same clock
sample when consuming an accepted repeat with `take_key_repeat`. The idle
scheduler reads `key_repeat_deadline` so built-in controls suppress both
delivery and wakeups. The shared `test_support::fresh_kernel` fixture is
available to WinCE handler tests through a development dependency.

## 2. Crate graph

Cargo declares the following direct dependencies between workspace members.
The table includes optional and platform-specific runtime dependencies. It
omits build, test and third-party dependencies. Update it with
`python3 tools/check-workspace.py --print-table` after changing the manifests.

<!-- workspace-dependencies:start -->
| Workspace package | Direct runtime dependencies |
| --- | --- |
| `pocket-android-jni` | `pocket-core`, `pocket-library`, `pocket-netcf`, `pocket-session` |
| `pocket-cab` | `pocket-host-fs` |
| `pocket-cli` | `pocket-core`, `pocket-host-fs`, `pocket-library`, `pocket-session` |
| `pocket-core` | `pocket-cab`, `pocket-cpu`, `pocket-host-fs`, `pocket-kernel`, `pocket-pe`, `pocket-snapshot`, `pocket-winceapi` |
| `pocket-cpu` | None |
| `pocket-d3dm` | `pocket-gles` |
| `pocket-desktop` | `pocket-core`, `pocket-library`, `pocket-netcf`, `pocket-session` |
| `pocket-gles` | None |
| `pocket-host-fs` | None |
| `pocket-kernel` | `pocket-cpu`, `pocket-host-fs`, `pocket-pe`, `pocket-snapshot` |
| `pocket-library` | `pocket-cab`, `pocket-host-fs`, `pocket-kernel`, `pocket-netcf`, `pocket-pe` |
| `pocket-netcf` | `pocket-cab`, `pocket-d3dm`, `pocket-gles`, `pocket-kernel`, `pocket-snapshot` |
| `pocket-pe` | None |
| `pocket-session` | `pocket-core`, `pocket-library`, `pocket-netcf` |
| `pocket-snapshot` | None |
| `pocket-winceapi` | `pocket-cpu`, `pocket-d3dm`, `pocket-gles`, `pocket-kernel`, `pocket-pe`, `pocket-snapshot` |
<!-- workspace-dependencies:end -->

| Crate | Responsibility |
| --- | --- |
| `pocket-host-fs` | Shared host file locking, copying and publication. |
| `pocket-cab` | Extracts Windows CE CABs and interprets their installation metadata, including destination paths. |
| `pocket-pe` | Parses and lays out PE32 images; collects imports, exports, resources, icons. Detects managed (.NET CF) images. |
| `pocket-cpu` | `Cpu` trait over two backends: `stub` (trace-only) and `unicorn` (Unicorn Engine 2). |
| `pocket-kernel` | The address space, `KernelState`, thunk/IAT machinery, the run loop, and host subsystems: VFS, registry, framebuffer, GDI, GAPI, audio, fonts, message boxes, native thunks. |
| `pocket-winceapi` | The guest-facing API surface. One module per emulated DLL; registers handlers into `WinCeDispatcher`. |
| `pocket-d3dm` | Direct3D Mobile transforms, vertex buffers and device commands. Uses the GLES renderer without depending on the guest runtime. |
| `pocket-gles` | OpenGL ES 1.x emulation with software and native GPU backends: geometry, rasterization, textures, fixed-point and matrix math. Host-side only — knows nothing about guest memory. |
| `pocket-core` | Wires loader + CPU + kernel + dispatcher into an `Emulator` the frontends drive. |
| `pocket-session` | Shared Desktop/Android native launch configuration, snapshot commands, verified restore targets, compatibility policy, capture rendezvous, child-job lifecycle and cold device restore. UI/JNI and presentation remain in frontend adapters. |
| `pocket-snapshot` | Bounded bincode/zlib streams and buffered I/O for native and managed payloads. No kernel, GPU, game catalogue or frontend dependency; state schemas belong to their owners. |
| `pocket-netcf` | Executes supported Compact Framework IL and adapts managed APIs to shared host services. |
| `pocket-library` | Imports desktop installer containers and manages the game catalogue, installation state and per-game metadata. [Supported installers](../README-DETAILED.md#pocket-pc-installers) |

Frontends: `pocket-cli` (headless, scriptable — the one to use for
debugging), `pocket-desktop` (egui), `pocket-android-jni` plus the Kotlin
app in `pocket-android`.

### Desktop and Android launch configuration

Desktop and Android call the same [process driver](../crates/pocket-session/src/launch/process.rs).
Keep process ordering and resource lifetimes there. The frontend adapters supply
host services, diagnostics and the final image. Use the calling frontend's
Unicorn flag even in a workspace build with unified features. Preserve the
[managed child rules](../crates/pocket-session/src/launch/process_policy.rs)
when a guest path is supplied without a startup handshake.

The driver builds a [NativeLaunch](../crates/pocket-session/src/launch/mod.rs)
from the selected game, pinned settings and PE metadata. Configure input before
the managed/native split. For native code, load the image before applying
process settings, attach inherited handles before dividing memory, and keep the
graphics pack active throughout execution. Android publishes its audio tap
before starting playback. Desktop owns texture capture and the cellular prompt.

[Guest mounts](../crates/pocket-session/src/launch/guest.rs) are ordered. Preserve
the desktop-only expresso alias and child directory overrides. The guest path
selects the executable, while the [startup handshake](../crates/pocket-session/src/launch/startup.rs)
selects child arguments and acknowledges readiness before waiting for permission.
After [execution](../crates/pocket-session/src/launch/execution.rs), present the
final frame before classifying the exit. Release memory and publish process
completion before joining children that may be waiting for the parent.

Use the [checkpoint dispatcher](../crates/pocket-session/src/snapshot/capture.rs)
for both frontends. Restore before registering the final process ID. Never wait
for another CPU while holding the execution gate. The checkpoint domain elects
the single owner of shared device state. Local UI requests do not confer
ownership. Transfer [pending replies](../crates/pocket-session/src/snapshot/replies.rs)
to the writer only after capture succeeds. Report interrupted or conflicting
requests explicitly.

Keep shared session rules in `pocket-session`. Frontends cannot depend on one
another. Each GUI's `unicorn` feature must enable `pocket-session/snapshots`
independently. Run `python3 tools/check-workspace.py` and
`python3 tools/tests/test_quality_checks.py` when changing the feature graph.

Use [SessionFailure](../crates/pocket-session/src/control.rs) to publish the
first failure before signalling a stop. A local error takes precedence in
that process's diagnostic. A user stop alone has no error. Reset the shared
cause and stop flag only after every worker from the old session has joined.
On Android, route user cancellation and the restart decision through
[SessionStop](../frontends/pocket-android-jni/src/session_stop.rs). User stop
is terminal for this session. A restore may clear a temporary stop only while
holding the same lock as the user stop. Keep joins, channel operations and
frame cleanup outside that lock.

Keep Desktop worker events in arrival order. A cancelled
[library operation](../frontends/pocket-desktop/src/app/library_events.rs)
ends only its own handler. For [session events](../frontends/pocket-desktop/src/app/session_events.rs),
finish the previous worker, check restore and save replies, then launch a
queued game before reading its first frame. Each [pending reply](../frontends/pocket-desktop/src/app/async_reply.rs)
retains its original game until delivery or disconnection. An empty channel
requests another poll. A late save can update only its own slot.

The Desktop [update loop](../frontends/pocket-desktop/src/app.rs) drains worker
events before dialog selection and again after keyboard and stylus input.
Keep the two [dialog passes](../frontends/pocket-desktop/src/app/frame_dialogs.rs)
on opposite sides of the normal gamepad pass. Blocking dialogs handle their
own input. Startup and import prompts consume the actions already collected.
After [viewport updates](../frontends/pocket-desktop/src/app/frame_update.rs),
only a [completed frame](../frontends/pocket-desktop/src/app/frame_view.rs)
can enable [image-driven redraws](../frontends/pocket-desktop/src/app/frame_policy.rs).

On Desktop, keep [gamepad dispatch](../frontends/pocket-desktop/src/app/gamepad_input.rs)
separate from [navigation](../frontends/pocket-desktop/src/app/gamepad_navigation.rs).
Process capture and dialogs before ordinary bindings. Release bound keys even
after focus loss. Route [keyboard](../frontends/pocket-desktop/src/app/keyboard_input.rs)
and [virtual pad](../frontends/pocket-desktop/src/app/input_routing.rs) changes
through [HeldButtons](../frontends/pocket-desktop/src/app/held_buttons.rs).
Only the first press and the last release of a shared key reach the guest.

Keep [input routing](../crates/pocket-session/src/input/routing.rs) per process.
Offer the physical key to the media player before phone conversion, including
releases after playback ends. Pass every Geofence event to the guest. Desktop
coalesces simulated fixes until the end of the input batch. Android updates
on each press outside CE. Apply player commands after releasing the input lock.

Build [Compact Framework options](../crates/pocket-session/src/launch/managed.rs)
from the same pinned configuration and image as the native launcher. Keep the
Android receiver available for cold restore and preserve each host's stop and
discard decisions.

Route native frames through [FramePoll](../crates/pocket-session/src/presentation/publish.rs). Check [publication history](../crates/pocket-session/src/presentation.rs)
before acquiring a shared GPU frame or reading pixels. An unchanged desktop
present consumes the explicit boundary. A throttled draw stays pending. Android
consumes a forced CPU refresh only when its slot is due. Keep CE composition
and pixel transport in the frontends. Both adapters run the same
[deferred readback checks](../frontends/tests/deferred_read.rs) before checking their own pixel formats.

Poll live requests once with `take_pending` in the [child dispatcher](../crates/pocket-session/src/launch/child.rs).
Pass the synchronous launch flag only when a checkpoint handler is installed.
Use `prepare_game` for both live and suspended requests. Cold restores already carry
a resolved executable. Run the [card tests](../frontends/tests/child_card.rs)
against both the absolute Desktop mount and the relative Android mount.
Desktop inherits the parent clock. Android uses the host clock for live concurrent
children. Both use the inherited clock for checkpoint jobs. Keep synchronous
Unicorn requests parked at the snapshot rendezvous. A successful CreateProcess
reply leaves the child held until the guest has received its handles. Scheduled
launches have no caller to release them, so the dispatcher does that directly.

Keep the [exit status and parent reply](../crates/pocket-session/src/launch/error.rs)
separate. A missing parent override preserves the startup guard's error.
Desktop permits a trace-only CPU fallback. Android requires Unicorn.
Exercise the shared rules with `cargo test -p pocket-session --lib launch::`
and run the [child startup tests](../frontends/tests/child_startup.rs) in both
frontend test targets with Unicorn enabled.

## 3. The guest address space

Every constant below lives in `crates/pocket-kernel/src/lib.rs`. The map
is fixed, not discovered — a game that hard-codes an address is relying on
these exact values.

| Region | Base | Size / stride | Purpose |
| --- | --- | --- | --- |
| Slot 0 alias | `0x0001_0000` | `0x0002_0000` | `SLOT_ALIAS_BASE`. WinCE ran the active process aliased into slot 0; images based at `0x0001_0000` are mapped here *as well as* at their own base. |
| Module region | `0x3000_0000` | stride `0x0100_0000`, end `0x4000_0000` | `MODULE_REGION_BASE`. Where an image goes when its requested base is taken or unusable. 16 slots. |
| Heap | `0x5000_0000` | `0x0400_0000` | `HEAP_BASE` / `HEAP_SIZE`. Backs `malloc`, `LocalAlloc`, `VirtualAlloc`, `HeapAlloc` — one backing allocator with distinct private heap owners. |
| Stack | top `0x6000_0000` | `0x40000` | `DEFAULT_STACK_TOP` / `DEFAULT_STACK_SIZE`. Grows down. Each extra thread gets its own stack below this. |
| Thunk pool | `0x7000_0000` | `THUNK_STRIDE` = 32 | `THUNK_REGION_BASE`. One 32-byte slot per import. The slot address *is* the identity of the import — see §5. |
| Synthetic framebuffer | `0x7800_0000` | screen-sized | `SYNTHETIC_FRAMEBUFFER_BASE`. What `GXBeginDraw` hands the guest when there is no real device buffer. |
| Kernel traps | `0xF000_0000` | `0x0001_0000` | `KERNEL_TRAP_BASE`. Hooked addresses that are never real code. |
| Process exit | `0xF000_FF00` | — | `PROCESS_EXIT_TRAMPOLINE_VA`. Initial `LR`; see invariant 4. |
| Thread exit | `0xF000_FE00` | one per thread | `THREAD_EXIT_TRAMPOLINE_BASE`. Initial `LR` for spawned threads. |
| User KData page | `0xFFFF_C000` | `0x1000` | `USER_KDATA_PAGE_BASE`. CE's shared read-only kernel page. `USER_KDATA_STRUCT_VA` = `0xFFFF_C800`; the TLS array is at `USER_KDATA_TLS_ARRAY_VA` = `0xFFFF_CB00` with `TLS_SLOT_COUNT` = 64. Games read the tick count straight out of this page instead of calling `GetTickCount`, so it must be kept current every slice. |

Sentinel handles, deliberately outside every mapped region so a guest
that dereferences one faults loudly instead of corrupting data:

| Constant | Value |
| --- | --- |
| `FAKE_CURRENT_THREAD_HANDLE` | `0xC0DE_0001` |
| `FAKE_CURRENT_PROCESS_HANDLE` | `0xC0DE_0002` |
| `PROCESS_INSTANCE_HANDLE` | `0x1000_0000` |
| `GLES_CM_MODULE_HANDLE` | `0x1000_0004` |
| `GLES_CL_MODULE_HANDLE` | `0x1000_0005` |
| `HSS_MODULE_HANDLE` | `0x1000_0006` |

`pocket-pe` deliberately does **not** apply WinCE's XIP-in-ROM mapping or
per-process slot relocation. Each game gets a private flat 32-bit space,
so one contiguous mapping is enough; base relocations are applied only
when the requested image base is not free.


## 4. Loading, and the three IAT strategies

CAB import reads both `_setup.xml` and the MSCE directory table. A declared
install path such as `%CE1%\App\..\Vendor\App` resolves inside `\Program Files`
before mount selection. The catalogue migration updates the guest installation
prefix and matching submounts without moving files. Archive members and VFS
paths still go through their existing traversal checks.

**Which file to load is a decision of its own.** A cabinet from this era
often ships one executable per 3D chip and leaves the choice to a setup
DLL that runs at install time. Call of Duty 2's `SETUPDLL.999` probes
`Software\NVIDIA Corporation\GFSDK` and `\Windows\wmv9decoder2700g.dll`,
then renames `cod2_goforce.exe` or `cod2_gles.exe` over the `cod2.exe`
its shortcut points at. The isolated CAB registry setup cannot rename files,
so following the shortcut lands on the software renderer — a correct run at 13.7 fps
where the GoForce build does 39.1 fps on the same scenario, with the
whole GL ES layer sitting unused.
`pocket_library::accelerated_renderer_build` makes the choice the setup
DLL would have: when the shortcut target imports none of the GL ES
drivers we emulate, it looks for a sibling executable whose name extends
the target's stem, prefers the one importing the driver the cabinet
itself ships, and hands that back. The guest keeps seeing the installed
name — `GameEntry::launch_path` and the CLI's CAB path swap the file
behind the recorded `guest_exe_path`, so `GetModuleFileNameW` still
answers `\Program Files\COD2\cod2.exe`. Pinned by
`a_cabinet_that_ships_a_hardware_renderer_build_launches_it` and
`the_driver_the_cabinet_ships_decides_between_two_hardware_builds`.

CAB registry setup can execute ARM and Thumb callbacks with a staged registry
and read-only package files. Check the dispatched API, since an installer can
import functions it never invokes. Commit registry changes only after the
callbacks complete successfully.

`Process::map_into` (`crates/pocket-kernel/src/lib.rs`) is the whole
load path. In order:

1. Map each section at `image_base + virtual_address`, honouring the
   section characteristics for permissions.
2. If the image is based at `SLOT_ALIAS_BASE`, map it a second time into
   the slot-0 alias window.
3. Map the thunk pool, one `THUNK_STRIDE`-byte slot per import.
4. Map the User KData page and prime the tick fields.
5. For each import, pick **one** of the four strategies below and write
   the resulting address into `iat_va`.
6. Register dynamic exports so `GetProcAddress` can resolve names that
   were never in the import directory.

The strategies, in the order they are tried:

| Order | Strategy | Condition | Cost |
| --- | --- | --- | --- |
| 1 | **Native guest code** written into the thunk slot | The architecture-specific thunk generator supports the import. ARM COREDLL helpers can use ARM/VFP instructions; MIPS has its own native thunk table. | The native path runs without a host round trip. Hybrid memory helpers trap only on the fallback path. |
| 2 | **Constant return**: `mov r0, #imm; bx lr` | Native declined *and* `cpu.arch() == Arm` *and* `Dispatcher::constant_for` answers. | Zero host round-trips. Derby's imports hit this ~33% of the time. |
| 3 | **CPU-local register arithmetic** | ARM COREDLL wide division, remainder and conversion helpers, plus double-precision `sqrt`, `sin` and `cos`, on supported backends. | A Unicorn code callback computes the result and continues through a padded `bx lr` within the same backend run. The original slice deadline and guest floating-point state are preserved. Hooks are removed with their mappings. |
| 4 | **`bx lr` + code hook** → Rust `Handler` | Everything else. `ARM_BX_LR` = `[0x1e, 0xff, 0x2f, 0xe1]`; MIPS gets `MIPS_JR_RA`. | One host call per guest call. |

Strategy 2 is why invariant 2 exists: `constant_for` is consulted once,
at load time, and its answer is frozen into guest memory. Reserve this strategy
for answers that are independent of mutable state.

The dynamic-export DLL list in step 6 is maintained in `Process::map_into` /
`map_into_with_ce_layout` in `crates/pocket-kernel/src/lib.rs`. It includes
the EGL/GLES2, sensor, shell, networking and utility modules as well as core
WinCE, GAPI, DirectDraw and GLES1 modules. Consult that list and the dispatcher's
`dynamic_names` tables when adding an HLE module; handler registration alone
does not create a dynamically discoverable export.


## 5. Dispatch

A `Thunk` (`crates/pocket-kernel/src/lib.rs`) is the unit of
identity for an intercepted import:

```rust
pub struct Thunk {
    pub thunk_va: u32,        // slot in the thunk pool — the primary key
    pub iat_va: u32,          // where in the guest IAT the address was written
    pub dll: String,          // lower-cased, WITH the .dll suffix
    pub binding: ImportBinding,
    pub friendly_name: String,
}
```

A handler returns a `DispatchOutcome` (defined in `crates/pocket-kernel/src/lib.rs`):

| Variant | Meaning |
| --- | --- |
| `ReturnedR0(u32)` | Normal return. `void` handlers return 0; the guest ignores it. |
| `ReturnedR0R1(u32, u32)` | 64-bit return, low word in r0. |
| `JumpTo(va)` | Resume the guest at `va` instead of `LR`. Used to block modally by re-entering the same thunk — see `message_box_w`. |
| `Halt` | Stop the run loop. `ExitProcess`, `TerminateProcess`. |
| `Unimplemented` | Missing handler outcome; the kernel logs the missing API and supplies its fallback return. This is not implemented API semantics. |

**`resolve_handler` memoizes by `thunk_va` and import identity, including negative results**
(`crates/pocket-winceapi/src/lib.rs`). Runtime DLL slots may be reused after `FreeLibrary`: the cached DLL,
binding and friendly name must still match before a cached handler is used.
Changed import metadata at the same address replaces the cache entry. Handler
registration explicitly clears the cache.
Unresolved lookups fall back to `ignored_dll` → `ignored_dll_stub`.
`IGNORED_DLLS` in `crates/pocket-winceapi/src/lib.rs` currently holds only the `fmodce` prefix, with a
`FSOUND_GetVersion` → `0x4070_0000` override so version checks pass.

WinCE applications often import **by ordinal**. Check the effective DLL
table before adding a handler. Standalone defaults live in
`crates/pocket-winceapi/data/` and `crates/pocket-gles/data/`.
CE images supply selected system tables through `WindowsCeImage::load`.
GLES companion tables are local to the importer. An unresolved ordinal
can indicate an unnamed export or a gap in the selected table.

One module per emulated DLL in `crates/pocket-winceapi/src/`: `aygshell`,
`commctrl`, `coredll`, `ddraw`, `dlgtemplate`, `game_dlls`, `gles`, `gx`,
`hss`, `ole32`, plus `ordinals` and `lib`. Host-side subsystems live in
`crates/pocket-kernel/src/`: `audio`, `controls`, `font`, `framebuffer`,
`gapi`, `gdi`, `msgbox`, `native_thunks`, `registry`, `tracker`, `vfs`.


## 7. Two guest toolchains

PocketHLE-Reborn loads images from both the MSVC-era official toolchains and the
open-source CeGCC / mingw32ce one. They differ in ways that reach the
loader:

| | MSVC (eVC++ / VS2005-2008) | CeGCC / mingw32ce (GCC 4.1.0) |
| --- | --- | --- |
| Import DLL name | `COREDLL.dll` | `COREDLL` — **no extension** |
| CRT startup | `mainCRTStartup` | `crt3.c`, `__mingw_do_global_ctors` |
| Startup CRT calls | — | `_fpreset` before `main`, `_fcloseall` on the way into `ExitProcess` |
| Debug sections | MSVC-named | GNU-style numbered |

The suffix-less name is the one that matters. Every lookup path keys on
the lower-cased name **with** `.dll` (invariant 1), so a CeGCC image built
`("coredll", "malloc")` and missed `("coredll.dll", "malloc")` — and *every*
import silently degraded to an unimplemented stub. Because four
independent consumers share that assumption, the fix belongs at the single
boundary where the name enters the system, not in each consumer:
`normalize_import_dll` in `crates/pocket-pe/src/lib.rs` appends `.dll` to
a name that has no extension at all, and leaves anything already carrying
one alone (`.cpl` and `.drv` are real WinCE module extensions, and
`fmodce370.dll` must keep its dots).

`hello.exe` at the repository root is the CeGCC smoke test. A correct run
shows **zero** "unimplemented call" warnings, renders a "Test App /
Hello, World! / OK" message box, accepts Enter, and halts through
`ExitProcess`.


## 8. The synthetic message pump — read this before diagnosing a stall

There is no host message queue. `GetMessageW` and `PeekMessageW`
fabricate `WM_PAINT` / `WM_TIMER` traffic, and once
`synthetic_message_count` reaches `synthetic_message_budget` they
fabricate `WM_QUIT` (the message handlers in `crates/pocket-winceapi/src/coredll.rs`). The guest then runs its own perfectly ordinary shutdown.

A fabricated periodic `WM_PAINT` is not itself a background-erase request.
`DefWindowProcW` paints the class brush on the initial paint or after
`InvalidateRect(..., TRUE)`; an explicit `WM_ERASEBKGND` is always honored.
Otherwise a default window procedure can clear a frame rendered outside its
paint handler every 16 ms — Spider-Man - Toxic City exposed that as repeated
white flashes between its GDI blits.

Real client invalidations are level-triggered independently of the legacy idle
paint ticks. Reading a generated WM_PAINT does not validate its update region.
BeginPaint, ValidateRect and default native painting consume the region; internal
paint requests are one-shot. Keep input and ordinary posted messages first and
leave region ownership in shared GDI state. Ultima exposed missing retained
updates and extra synchronization during [GAPI repaint](GPU.md#native-window-repaint-and-gapi-presentation).

Desktop, Android and CLI runs default to unlimited messages. The executable
name and directory never determine the limit. Use an explicit
`--message-budget 240` for bounded CLI diagnostics. The independent slice
limit still applies. If a guest exits during startup or a fade, repeat
with `--message-budget 0` to rule out a synthetic quit.

**A guest that ignores `WM_QUIT` is halted rather than answered forever.**
`quit_or_halt` (`coredll.rs`) hands out the quit and, once the budget
has been spent for `QUIT_POLL_GRACE` = 64 further polls, ends the run.
X-Forge (Ball Busters, Sticky Balls) only acts on a `WM_QUIT` that came
from `GetMessage`; the one its `PeekMessage` pump receives is dispatched
like any other message and dropped. Repeating it meant the game never
reached its render branch again and spun in the pump until `max_slices`
ran out — Ball Busters froze on the publisher logo at frame ~230 and spent
the rest of the run at a fortieth of its frame rate. A pump that *does*
honour the quit breaks out immediately and only comes back through here
while tearing down, so 64 is slack, not a second budget.

The [guest input contract](FRONTENDS.md#guest-input-delivery) covers held-key
repeat, input ordering and the distinction between messages and key-state queries.


### NetCF calls and graphics submission

- Keep the order of services in `pocket-netcf/src/runtime/dispatch.rs`.
  Only a miss advances to the next service. A handled void call ends lookup,
  and a fault must reach the VM unchanged.
- Resolve Direct3D Mobile overloads by complete CLI signature after selecting
  the owner. Preserve the capability fallback for single-argument calls.
  Mesh and texture streams must validate the range and lock capacity before
  charging the VM or writing bytes.
- Keep IL comparisons and branches consistent for signed, unsigned and
  unordered operands. Test null references separately from numeric values.
- Share primitive ordering through `pocket-gles/src/raster/topology.rs`.
  Verify strip winding, loop closure and incomplete primitives across paths.
  Screen transfers must restore the caller's state before the next draw.
- Check both ordinary and ignored graphics tests on a host with EGL.
  Record the backend used, especially when testing on a software renderer.

### Callback and module boundaries

- Capture the four argument registers before a guest callback. Window and
  dialog returns preserve R0. A completed DispatchMessage restores the entire
  saved message frame, including the original R0 and nonvolatile registers.
- Validate a toolbar edit before applying it to the raw button records and
  the shell menu. A failed edit must leave both representations intact.
- Use the same DIB palette and color conversion for full and cropped reads.
  For packed pixels the original surface column selects the bit or nibble.
- Keep module planning, reservation and installation in that order. Publish
  exports before following imports so cycles reuse the published module.
  A rollback unmaps newly allocated pages and releases borrowed arena ranges.
- Share the capture budget across GLES2 resource types. Release temporary
  framebuffers on both success and failure. Restore programs before state.
- Both runners select the CE environment before reaping children and sample
  focus afterwards. Each frontend provides its own optional checkpoint flag
  to the shared launch path, even when Cargo unifies dependency features.

### WinCE dispatch and shared behavior

- Keep GLES2 context activation and uniform remapping in `gles2/renderer.rs`.
  The call modules in `gles2/renderer/` own argument reads and host calls.
  Guest object names pass through `GlIo` before reaching the driver.
- Preserve the service order in `coredll/message_dispatch.rs`. Worker pumps
  share queue priority. Only a blocking read reports WM_QUIT as false.
  A retry must retain the original registers and wait handles when
  `coredll/thread_scheduler.rs` hands execution to a worker.
- Keep item bounds, selection shifts and raw string packing in
  `coredll/control_items.rs`. Tree and header narrow text uses the ANSI codec.
  Preserve early returns that bypass repaint and notification.
- In `coredll/crt_format.rs`, byte capacities and UTF-16 capacities differ.
  Test odd byte lengths and both inline and va_list arguments.
- Named events, semaphores and mutexes share handle allocation. Reopening an
  existing name must preserve its state and reject mismatched object types.
- Shell document continuations handle phase-specific errors before the
  general HRESULT check. Keep DirectShow shared slots ahead of interface
  dispatch and validate source rectangles against native dimensions.

### Kernel resource lifetimes

The [process mapper](../crates/pocket-kernel/src/process_mapping.rs) maps image
sections before patching imports. Write the primary IAT before the optional slot
alias. Install coalesced hooks after both static and dynamic slots exist.
Keep the stack and heap setup ahead of the WinCE system pages.

The [VFS open path](../crates/pocket-kernel/src/vfs_open.rs) checks sharing and
publishes a device lease under the same lock. Keep driver creation fallible
before advancing the handle counter. Live opens and restored handles share the
same access checks. Only GPS enforces a single writer.

The [window layers](../crates/pocket-kernel/src/window_layers.rs) queue paint
messages before collecting backing surfaces. Do not fetch CPU pixels for an
unchanged native paint. The [classic compositor](../crates/pocket-kernel/src/window_compositor.rs)
clips each child to the parent client area and draws the caret after the children.

### Restoring a checkpoint

Keep [kernel validation](../crates/pocket-kernel/src/kernel_snapshot_validation.rs)
read-only and in error order. The [installer](../crates/pocket-kernel/src/kernel_snapshot_install.rs)
restores RAM before files, then binds services to live handles. Only identical
field moves belong in `move_fields!`. Keep migrations and resource checks explicit.
Discard the destination after an installation error.

The [VFS restore gate](../crates/pocket-kernel/src/vfs_restore.rs) spans the entire
process restore, including the final identity checks. Reserve aliases in the same
namespace for files, decoders and [devices](../crates/pocket-kernel/src/vfs_restore_devices.rs).
A reused object keeps its original lease. Release the shared table lock before
importing aliases. File contents stay queued until the caller installs them.

## 9. Run loop

The [kernel loop](../crates/pocket-kernel/src/run_loop.rs) checks
`--max-slices` before applying process controls. The [CPU slice](../crates/pocket-kernel/src/run_loop/execution.rs)
synchronizes TLS before DLL notifications and refreshes the tick page before
running guest code. Check for a thread switch again before dispatching a stop.

[Hooks](../crates/pocket-kernel/src/run_loop/hooks.rs) return one of three outcomes.
`Stop` exits immediately. `Resume` starts the next slice without a host poll.
`Present` allows waits, input and [presentation](../crates/pocket-kernel/src/run_loop/presentation.rs)
after releasing the execution gate. An exhausted instruction budget takes this
last path even when the guest made no API call. Only a checkpoint that requests
the gate reacquires it during the callback. Keep input polling independent of
framebuffer readback. The separate `--max-frames` limit bounds captured frames.

Use the same [register order](../crates/pocket-kernel/src/guest_registers.rs)
for DLL continuations, process controls and worker returns. Restore CPSR before
the banked registers and again after PC. A worker returning a handle overrides
R0 only after the saved context has been restored.

Frame-indexed `--tap` / `--key` inputs stay queued until their target
rendered frame. If the guest idles, the hook may release a press only when
it is one frame ahead; a matching key-up / pointer-up may follow early only
after its press has been queued, so a future release cannot cancel an
undelivered press. Far-future presses stay queued, so a later-menu action
cannot land on Cops & Robbers' startup sound prompt.

`message_box_w` (`coredll.rs`) is modal by re-entering its own thunk
via `JumpTo(ctx.thunk.thunk_va)`, capped at `MESSAGE_BOX_MAX_SPINS`
= 100 000. Hundreds of identical `MessageBoxW ... status:"trampoline"`
records in a trace are that mechanism working, not a spin — they are what
lets the host present frames while the box is up.


## 10. Threads and the cooperative scheduler

Within each process, one guest thread runs at a time. There is no host
thread per guest thread; the scheduler is cooperative and the only scheduling points are
`Sleep`, `WaitForSingleObject`, `WaitForMultipleObjects`, `GetMessageW`
and `PeekMessageW`. A guest that spins without calling one of those
starves every other thread by construction.**A blocking primary-thread `GetMessageW` is itself a scheduling
point.** Rayman Ultimate parks its engine on a worker thread and runs
only the classic pump on the primary; the pump's synthetic `WM_PAINT`
traffic made `GetMessageW` succeed forever, and the parked worker was
never resumed (`frame_counter` stayed `0`).
`resume_worker_reenter` (`coredll.rs`) now checks for a parked worker
before the pump's synthetic answer, resuming it once and re-entering
the pump afterwards; `GuestThread::parked_in_pump` preserves the
primary thread's `GetMessageW` call site across that hand-off.

A rendering worker may run without polling any messages. At an expired
quantum, a pending WinMM function notification or a consumed buffer for an
unpaused function device allows the worker to yield to the main pump.
Polling the cursor does not retire the header or call guest code. The pump
retains callback ownership and the worker retries the interrupted call.

**`CreateThread` parks the new thread and returns the handle to its
creator** (invariant 9). It does not enter the thread, `CREATE_SUSPENDED`
or not — that flag only decides whether `started` is set, i.e. whether
the scheduler may pick the thread up yet. Entering immediately is the
obvious-looking implementation and it breaks Toy Golf: its audio thread
dereferences the mixer at `[r5,#0x38]` that its creator has not stored
yet, faulting on a NULL read at `0x00000038`.

Two park helpers, both in `coredll.rs`:

| Helper | Use |
| --- | --- |
| `park_worker_at(.., return_r0)` | The call is finished. Resume past it, optionally with a return value in `r0`. |
| `park_worker_and_reevaluate` | The call is *blocked*. Re-park at `ctx.thunk.thunk_va` so it re-runs later with its arguments untouched. |

The distinction is not cosmetic. An `INFINITE` `WaitForSingleObject` that
resumes through `park_worker_at` finds `r0` overwritten with a return
value and waits on that instead of its handle. When the *main* thread
issues an infinite wait, nothing can signal the object from there, so the
permissive `WAIT_OBJECT_0` stays — honouring it would deadlock.

`retire_wave_buffer` delivers every [waveOut callback kind](#12-audio--two-transports).
The Event kind signals the handle that regulates guest refill. Toy Golf's
missing signal produced 1,036,104 `waveOutWrite` calls after one thread switch.

Worker threads never see the window queue's synthetic traffic
(invariant 7) — a worker running its own pump would dispatch forever.


## 11. Removable storage and stream devices

A game that shipped on a card checks the card is still there, and a
Windows CE program does that through the filesystem rather than through
any storage API. Three pieces make that work, all reached from
`CreateFileW`:

**`Vol:` is a handle on a volume, not a file.** CE exposes every mounted
volume as a `Vol:` pseudo-file inside it, so `CreateFileW("\\SD Card\\Vol:")`
returns something `DeviceIoControl` accepts for storage queries
(`crates/pocket-kernel/src/vfs.rs`). `Vfs` keeps those handles in a
table of their own, apart from open files — nothing reads or writes them,
and each carries the mount it named so a query can answer about *that*
volume.

**A volume has a serial, and for a Gizmondo card it is the card's own.**
`OpenVolume::serial()` never returns zero, because a guest that asks for
a serial and gets zero concludes the slot is empty. A Gizmondo card
states its serial in its own contents: beside the game directory sits a
four-byte marker file with the same name as that directory
(`\SD Card\GZGA200045\GZGA200045`), holding the serial of the card the
title was published on. Reporting that value is what makes the card in
the slot *be* the one the content was written for, which is what the
game is really asking. Any other volume gets an FNV-1a hash of its host
path, forced non-zero: arbitrary, but stable across runs.

**`IOCTL_DISK_GET_STORAGEID` (0x0007_1c24) is a two-call protocol.** It
fills a `STORAGE_IDENTIFICATION`: four DWORDs — size, flags, then *byte
offsets from the start of the header* to a manufacturer and a serial
string — followed by the strings. Two details are load-bearing
(`coredll.rs`):

- The strings do not fit in the bare header, so the first call fails with
  the required size in `dwSize`; the caller reallocates and asks again.
  Truncating instead would hand back a shortened decimal serial, which
  parses as a different and wrong number.
- `dwFlags` bit 1 means "serial number invalid". Leave it clear.

Ball Busters reads the serial as
`strtoul((char *)id + id->dwSerialNumOffset, NULL, 10)`, so answering
with a zeroed buffer gave offset 0 and serial 0 — an empty slot, and the
game's "SD card removed" screen instead of its menu.

**`MAS1:` is the Gizmondo's MP3 decoder.** CE exposes the Micronas MAS
chip behind the console's audio as a stream device; a title plays music
by opening `MAS1:`, configuring it with a `DeviceIoControl`, and writing
MP3 frames to it. Nothing here decodes MP3, but the device still has to
open and accept both, because a missing one is not a case these games
handle: Ball Busters builds its music player by opening the device first
and the file second, and on failure leaves the player zeroed — then calls
it anyway on the next loading tick and dereferences a NULL stream.
Swallowing the frames is what gets the game past its loading screen.

Both pseudo-devices resolve *before* path resolution, since neither is a
file and `resolve` would otherwise fail them.


## 12. Audio — two transports

[`AudioEngine`](../crates/pocket-kernel/src/audio.rs) mixes guest PCM from
`waveOut` with decoded HSS/PlaySound voices.

### waveOut and WinMM mixer

`waveOutWrite` submits guest-decoded PCM. `WHDR_DONE` follows actual consumption.
For auto-reset CALLBACK_EVENT, retain additional completions in
`WaveOutState.event_done` while the event is signalled and deliver them after it
clears. Preserve binary SetEvent and manual-reset coalescing; discard queued
completions when the device closes or the event disappears. Stuntcar Extreme
needs separate notifications to refill its stream during long host callbacks.
Use the driver's default CPAL buffer size and preserve sample order and rate.
[Audio validation](history/VALIDATION.md#audio-completion-and-mixing)

`service_wave_out` runs from `waveOutWrite`, the message pump and `Sleep`.
Zuma waits in `Sleep(0)` for its buffer-done callback. Its `waveOutProc` can
itself call `Sleep(0)`: restore saved registers only when SP has returned to
the saved value less `WAVE_PROC_STACK_BYTES` for the fifth argument. Deeper
stacks belong to nested calls. [Zuma reproduction](../proof/zuma/README.md)

[`coredll/mixer.rs`](../crates/pocket-winceapi/src/coredll/mixer.rs) exposes
one stereo PCM wave source and speaker volume, with ANSI/wide aliases.
Mixer and wave handles are distinct; HMIXER is optional. ONEBYID ignores
`dwLineID`; TARGETTYPE validates wave capabilities. Apply volume to current
and future guest PCM streams, leaving host volume alone. MMRESULT failures
preserve LastError. The virtual mixer exposes PCM output only.

### HSS, decoding and voice ownership

[`hss.rs`](../crates/pocket-winceapi/src/hss.rs) decodes PCM/WAV, ADPCM and
Protracker content according to bytes, including modules named `.tkm`. The
C++ ABI passes `this` in r0. HssState uses that pointer as a host key and
leaves the opaque guest object untouched. Preserve both load overloads
(`?load@hssSound@@QAAHPBG@Z`, `?load@hssSound@@QAAHPAX_N@Z`) and volume
setter/getter pairs required by JumpyBall.

Open and load succeed with zero; a repeated live open returns -2. Failed
loads return a negative error and release the old clip. Playback returns a
channel index, including zero. Resource loads select named WAVE/PTMOD by the
low 16 bits of the ID in the specified module. Missing IDs fail. Memory and
resource loads avoid mutable-address caches. Suspend freezes that speaker's
groups, including new voices, without losing individual pauses. Close stops
only that speaker and permits reopening. Yeti OGL relies on the repeated-open
result; its missing WAVE IDs require matching original resources.

[`tracker.rs`](../crates/pocket-kernel/src/tracker.rs) combines the high sample
nibble in cell byte 0 with the high nibble of byte 2. Keep the mix-bus DC
blocker for DC-heavy JumpyBall samples. Render once at load through the order
table; size `MODULE_SECONDS` to avoid mid-phrase loop seams and reuse decoded
tracks by path through an Arc.

`VoiceParams` keeps looping, group and gain. JumpyBall's `stopMusics` leaves
effects active. Android AudioTap and CPAL resample each voice's own rate and
channels; the legacy PCM ring cannot represent mixed-rate voices such as
Fade's 22050 Hz and 8000 Hz effects. A waveOut flush preserves the active output
format when independent voices remain; a full flush clears them. Exercise mixed
rates, mono/stereo, preview without consumption and group controls in tests.

### Audio diagnosis

`--dump-audio-to` captures PCM at submission in order, with the first
format in the WAV header. Verify audible output with the actual mix and
host stream, not submission alone. Check `run_audio_worker` warnings for
missing devices, unsupported formats, stream/thread failures or disabled
`audio-cpal`. `AudioEngine: opened …` confirms the host stream. The Windows
GUI writes a fresh `<library root>/pockethle-gui.log` per launch; reproduce
with the CLI when console diagnostics help.

## 14. Working on this repo

Use the [build guide](BUILD.md#validation) for prerequisites, test commands and
[guest smoke commands](BUILD.md#guest-smoke-commands).

1. Check clean exits with the [message budget](#8-the-synthetic-message-pump--read-this-before-diagnosing-a-stall),
   then inspect missing handlers and ordinal warnings.
2. With zero frames or repeated captures, inspect [pixel authority and image
   identities](GPU.md#rendering-and-presentation), including deferred GAPI and EGL.
   A false `GetClassInfoW` result can leave `CreateWindowExW` with `wndproc=0`.
   Mini-Dogfight uses fullscreen dimensions such as `100%`; `_wtol` must accept
   the numeric prefix for its StretchBlt destination.
3. For single-thread hangs, trace worker wake-ups before reading guest disassembly.

Name the title that requires a compatibility rule and place shared fixes at
the owning boundary. Name regressions for behavior and verify that reversing
the fix fails the test. Save evidence in `proof/<game>/` with a README; rotate
COD2 captures 90° for viewing. Keep credentials, keys and tokens out of files,
logs and commits. Follow the [commit policy](#documentation-authority-and-scope).

Legacy MSCE CAB install roots are common component ancestors even if every
file is under a subdirectory. Find the root across `bin/`, `resources/GUI/`
and other descendants to preserve installation paths and resource enumeration.
`nested_install_subdirectories_share_their_true_root` pins the contract.

## 15. Image and thread memory lifetimes

See the [runtime lifecycle rules](WINCE-RUNTIME.md#image-and-thread-lifetimes) for
image mappings, unload and stack retirement. The [GPU guide](GPU.md#authority-and-lifetimes)
owns bitmap deletion while live or saved DCs retain a selection.

## 16. Guest RAM diagnostic and failure contracts

The unified `tools/hardware-diag` application owns public RAM/VFS diagnostics;
its suites also generate private ARM PE/DLL fixtures. Keep diagnostic identity
and device profiles explicit; never add a game-name bypass for passing a test.
`pocket-core/tests/ram_guest.rs` executes real ARM fixtures with Unicorn and
checks reports and teardown. Follow the unified tool README to rebuild fixtures
when guest C or imports change; old standalone-tool build paths are obsolete.

`FormatMessageA/W` formats guest strings, PE message resources and supported
system errors through the existing ANSI/printf helpers. Allocated results belong
to the process heap and are freed with LocalFree; unsuccessful publication refunds
the allocation. Unknown system messages, unsupported explicit languages and
64-bit/float inserts and unsupported format qualifiers fail explicitly. Resource messages require neutral language
and use the loader's selected leaf; system messages support neutral/US English.
No complete multilingual catalogue is provided. Message text is bounded to
32,767 UTF-16 units and each source resource to 1 MiB. No host files or extra
resource arena are involved. Narrow
StringCch/StringCb copy, append and length APIs preserve guest bytes and return
bounded-buffer HRESULTs; existing wide-string handlers retain their behavior.

The guest clipboard belongs to the existing shared handle domain. Its canonical
bytes and registered format names are independent of any CPU lifetime; no host
clipboard or host filesystem is consulted. Each process caches its own HLOCALs,
identified by source format and publication revision. SetClipboardData transfers
its supplied global block to that local clipboard owner. GetClipboardData returns
a borrowed cached block; LocalFree/HeapFree and realloc reject those owned blocks.
GetClipboardDataAlloc instead returns a caller-owned copy, released with LocalFree.
Emptying/replacing content invalidates other processes' caches; each process frees
its stale blocks on its next clipboard operation. Process teardown releases its
lock and owner window while shared bytes survive for other processes. Thread exit
releases its lock; window destruction clears its ownership.

Text retains the existing ANSI/Unicode conversion, shared with EDIT copy/paste.
EDIT copy allocates and writes before publishing, so OOM leaves the old clipboard
and the selected text intact. Canonical data is bounded to 32 MiB in total;
registered names are case-insensitive and limited to 255 UTF-16 units. Opaque
global-memory formats are copied byte-for-byte; delayed rendering and GDI object
formats are explicitly rejected. Poisoned shared ownership is a typed SharedState
error, propagated to the session diagnostic instead of synthesized API success.
See [clipboard ownership](https://learn.microsoft.com/en-us/previous-versions/windows/embedded/ms929216(v=msdn.10))
and [snapshot ownership](SNAPSHOTS.md#coordinated-processes).

Typed image-page OOM propagates through the dispatcher to the session diagnostic,
including ordinary HLE handlers. It must not be downgraded to a generic zero result.
API-level allocation failures still return their documented error codes.

[WinCE windows and controls](WINCE-CONTROLS.md) owns the USER contracts for
properties, deferred layout, callback packets and window backings. See
[WinCE window records](SNAPSHOT-WINCE-FORMAT.md#window-layout-control-and-paint-records)
for their checkpoint ownership.

LocalFree failure returns its input handle; HeapFree failure returns zero.
Size queries and realloc failures must set the calling thread's error and
preserve the original allocation. A failed realloc copy releases the new
reservation before propagating a CPU error. Process and private heaps copy
moved blocks and zero new tails in chunks of at most 4 KiB.

HeapCreate assigns a process-local handle. Private heaps share arena space
and physical page accounting with the process allocator. Each private heap
owns its own blocks and payload quota. Initial capacity is checked against
available space and committed on demand. A zero maximum allows growth.
Zero-length requests consume one quota byte. A process may have 4,096 live
private heaps. Handles are never recycled during its lifetime. HeapValidate
checks handle and block ownership. HeapDestroy releases all remaining blocks
of the named private heap and rejects the process handle. CeReadRecordPropsEx
uses the requested heap when growing a buffer. Extended database notifications
still use the process heap. Movable local handles remain unsupported.

LoadLibrary errors distinguish absent modules, invalid images, exhausted RAM
and rejected attach. Missing exports and invalid module handles set errors.

Off-screen DirectDraw allocation failure must return E_OUTOFMEMORY and a null
output, never substitute the panel mapping. Check dimension multiplication
before allocation. Failed object allocation rolls back partial heap blocks and
the new pixel buffer. Test fixtures must give the allocator the same arena
capacity as the mapped CPU heap. Sleep already switches directly to a ready
worker; scheduler tests must preserve that behavior.

Host-run child process completion is deferred until `run_process` has dropped
the child emulator, including its CPU image and heap RAM charges. Use
`HandleTable::defer_process_exit` before guest execution and
`complete_process_exit` after teardown. Guest exit codes are recorded earlier
but process waiters and remote process exit queries must not observe them yet.
Thread exit remains independently observable. Preserve the delayed-cleanup
regression: a parent cannot finish its process wait while four child pages
are still charged. VFSTEST keeps its strict NAND/RAM equality check.

Cross-process handle tests cover alias closure, parent teardown, retained shared
state and final reference cleanup. See [process and thread controls](#21-independent-processes-and-remote-thread-controls)
for the execution and scheduling contract.

The guest diagnostic writes its report to `\Flash Disk\RAMTEST.TXT`, not
beside its executable on the read-only SD card. The Unicorn integration test
must use a read-only SD mount and writable Flash Disk, as the desktop runner does.



## 17. Native DLL thread and normal process notifications

See [DLL lifecycle notifications](WINCE-RUNTIME.md#dll-lifecycle-notifications)
for callback state, worker entry/exit, normal detach and forced termination.

## 18. Runtime native dependency graphs

See the [native dependency graph](WINCE-RUNTIME.md#native-dependencies) for
import binding, attachment order, unload roots and transactional failures.

## 19. Demand commitment of ARM image pages

The loader passes each section to `Cpu::map_image_region` as a borrowed
slice. The backend reserves a page-aligned range without cloning the
whole section. Each cold page owns its initialized bytes (none for
zero-fill) and retains its original protection. The first guest fetch,
read or write, or an HLE host access, commits that page, restores its
initialized data, zeros the rest and discards the backing copy.
Subsequent writes remain in the
resident backend page; never restore old backing over dirty data. The PE is
still parsed and relocated at load time; this is deferred physical commitment,
not a new disk-streaming reader or an eviction mechanism.

Unicorn's virtual TLB fill materializes cold pages before supplying a physical
translation. The architectural-TLB fallback uses its existing invalid-memory
hook. Do not install per-instruction or valid read/write hooks: those disable
normal fast paths. Host helpers must page in too; Unicorn's host memory calls
can reenter TLB hooks, so never hold an ImagePages/GuestMap RefCell borrow
across mem_write or mem_unmap. StubCpu follows the same host-access semantics.
The legacy low slot alias remains eager and MIPS keeps its existing loader.

ImageMemory is a shared per-process physical-page counter attached to the
same MemoryDivision as heaps/stacks. Heap::program_pages includes it. Reserve
ranges do not consume program RAM. Each successful page-in acquires one page;
allocation or initialization failure releases the charge and leaves the page
retryable. Profile switches include resident image pages and roll back on
insufficient capacity; rebinding the same device must not double-charge.

Runtime DLL mapping records complete virtual ranges for cleanup, but only
thunks and image pages actually accessed are charged. Bind imports and
preflight required entry pages before starting attach callbacks. Image
page-in OOM during that transaction returns LoadLibrary NULL/error 8 and
releases all new reservations/exports/charges/slots. Guest-access page-in
OOM stops with an explicit CPU fault rather than silently overcommitting RAM.
Do not eagerly materialize a whole image merely to query exports or unload it.

Unmap validates the entire image range, removes resident backend pages and
cold backing, refunds only resident charges, and clears hooks/TLB/code caches
before address reuse. Pages cannot reappear after unload; a reload restores
original initializers and zero-fill instead of the previous dirty data.

Initialize ARM Unicorn with 4 KiB pages to match the flat WinCE memory
contract. The ARM926 default is 1 KiB and caps physical section indices at
1024. A process using the native browser can exceed that cap while faulting
in DLL pages. Keep the 4 KiB granularity for both ARM TLB modes.
When restoring older checkpoints, align their 1 KiB fetch promotion hints
to the current 4 KiB page and merge duplicates. Mapping permissions retain
the original values.

The RAMTEST v5 image warms its own code/data before baseline measurements so
unrelated first-use pages cannot change an allocation/refund comparison.
pageprobe.dll separately tests cold code, initialized data, zero-fill, repeated
accesses, untouched tails, dirty-data persistence and unload/reload. The three
Unicorn process-exit variants still run all DLL lifecycle/dependency tests.



## 20. TLS context and API errors

TLS slot allocation is per process (64-bit bitmap); slot values are per thread.
All profiles publish the active thread and process IDs at KData +0x08
and +0x0C. Inline CE accessors must agree with GetCurrentThreadId and
GetCurrentProcessId. A constant pseudo-handle can make the FMOD mixer
wait for itself at a song change in Age of Empires. Snapshot restore
invalidates the cached IDs before the next guest instruction.

The KData lpvTls pointer still addresses the active guest array at 0xFFFFCB00.
The kernel owns the slot bitmap, active owner, cached IDs and parked TLS
windows. Use its allocate, release, read and write methods for both TlsCall
and named imports. A saved scheduler cannot contain a parked copy of the active
window. The kernel tracks which thread owns the live array. On a context switch, save
its contents and restore the target thread's snapshot (or zeros on first entry)
before executing any guest code or DllMain. Read the actual guest window rather
than reconstructing values from TlsSetValue calls: CE CRTs write it inline.
The central run-loop boundary covers all scheduler transitions, including a
worker-to-worker handoff. TLS handlers also synchronize for direct API dispatch.
The fast path for the same owner performs no CPU memory access.

TlsAlloc and TlsFree clear the selected slot in the active window and every
saved thread, avoiding stale values after reuse. Publish the bitmap change
only after the guest write succeeds. Exhaustion returns TLS_OUT_OF_INDEXES
and error 8. Invalid Get/Set/Free indices and Free on an unallocated slot fail
with error 87. CE Get/Set deliberately validate only the range 0..63, not the
allocation bitmap. Successful TlsGetValue clears the calling thread's error
(also when returning NULL); successful Alloc/Set/Free preserve it.

Keep TLS available through normal thread/process detach notifications. Drop
the saved array only after the thread is finished; never re-save a finished
outgoing owner. Process teardown clears snapshots and the slot bitmap after
normal detach. Values are opaque pointers: cleanup never frees pointees.
Host snapshots do not introduce a second guest mapping or physical RAM charge.
Each process owns its own KData window, bitmap and snapshots; switching back
to a preserved launcher retains its TLS state with the rest of its CPU/state.

WaitForMultipleObjects validates count and the handle-array pointer before
reading it. Parameter failures return WAIT_FAILED/error 87; null, invalid-value
and closed handles return WAIT_FAILED/error 6. Failure must not consume a
signalled event or semaphore. Preserve typed image-page OOM instead of treating
it as an invalid pointer. Existing compatibility for unmodeled wait-object
classes is unchanged; this audit covers TLS and the RAM/thread/handle error
contracts, not a claim that every emulated WinCE API is fully conformant.

The ARM v6 diagnostic runs 128 checks, including actual main/two-worker TLS
switches, inline access, zero initialization/reuse, LastError, exhaustion,
invalid waits and TLS availability/modification in native DllMain attach and
detach. All three process-exit variants verify reports and empty TLS snapshots
at teardown. No production instrumentation or game-name special case is added.



## 21. Independent processes and remote thread controls

Generic CreateProcessW launches a CPU/kernel on its own host thread. A shared
handle domain assigns unique process/thread IDs and provides a gate around
API dispatch and teardown. A guest CPU slice also takes the gate when the
process has mapped file views, because the CPU can access shared pages directly.
Processes with private CPU mappings can run instruction slices in parallel.
Frame hooks and startup acknowledgement run outside the gate so recursive
SDCreateProcess and remote startup can proceed. On Desktop Unicorn,
SDCreateProcess parks its caller at a mutable CPU checkpoint on its owning host
thread and starts the foreground child on another host thread. The caller keeps
its checkpoint participant and suspended native runtime until the child finishes.
No execution gate may be held while waiting or rendezvousing. Command lines use
the same WinMain/GetCommandLineW initialization as generic child startup.
Non-Unicorn builds retain the legacy same-thread handoff.

Creation is transactional: resolve/validate the image, construct the child,
attach shared handles and physical RAM, initialize WinMain/GetCommandLineW,
acknowledge readiness, write PROCESS_INFORMATION, then release the startup gate.
An invalid output pointer must never execute the child; initialization/OOM
failure returns an API error and refunds resources. Dead callers cancel held
children. CE fInheritHandles must be FALSE; duplication remains explicit.
Supported creation flags are 0 and CREATE_SUSPENDED; other flags fail with
ERROR_NOT_SUPPORTED instead of pretending to implement debugging.

Remote SuspendThread/ResumeThread update authoritative counts in the domain
and queue requests for the owning CPU. Apply requests at slice boundaries and
before dispatching an already reached API hook. Save the exact continuation
before parking; never execute the stale hook after changing its owner/PC.
Remote termination does not execute guest detach callbacks. Preserve primary
thread exit status while workers keep the process alive; final worker/process
exit signals the appropriate object and releases stacks/TLS/abandoned mutexes.
A child may outlive its parent: drop the parent's emulator before joining
children, while shared handles/RAM remain alive through child references.

Game sessions share stop/input and only their foreground process submits frames.
Imported Windows CE environments instead compose process-owned window layers
through the shared CE desktop, retaining taskbars, popups and input ownership. All process jobs must finish before completing the session. API state
is per process; thread-local multimedia stays on the owning host thread.
Coordinated desktop checkpoints rendezvous every participating CPU without
holding the execution gate. Capture/restore each graphics/media runtime on its
owning host thread. Rebuild shared handle/VFS/section identity before releasing
any continuation, then use one resume-clock epoch for the device. See
[Snapshot internals](SNAPSHOTS.md) for the shared codec and commit barrier.
ARM v7 verifies all 132 RAM checks plus the separate process/orphan reports in
three exit variants; the real desktop runner executes the same process probes.
No temporary instrumentation or game-specific exception is introduced.


## 22. VFS contracts and per-device storage

The [runtime VFS contract](WINCE-RUNTIME.md#vfs-and-stores) owns path resolution,
sharing, stream semantics, quotas and checked guest outputs.

## 23. DirectDraw DXPAK and compact Mobile interfaces

See [DirectDraw surface interfaces](GPU.md#directdraw-surface-interfaces) for
compact and retained ABI selection, descriptor sizes and slot dispatch.

## 24. Key release ordering and repeat cadence

See [guest input delivery](FRONTENDS.md#guest-input-delivery) for pending-event
ordering, aliases and keyboard repeat.

## 25. DirectDraw display timing and complete primary frames

See [DirectDraw timing](GPU.md#directdraw-timing-and-primary-frames) for blank
waits, complete primary frames and publication boundaries.

## 26. Frontend input polling is independent of pixel readback

See [guest input delivery](FRONTENDS.md#guest-input-delivery) for independent
input polling and framebuffer readback.

## Blocking message pumps and worker readiness

GetMessageW blocks the caller, not the whole process. Keep real event state,
original MSG pointer, filters, LR, worker eligibility and continuation identity.
Do not manufacture a message or FALSE return to yield. After checking due
messages and handing off to any runnable worker, an empty classic main pump
retries outside the shared execution gate. Its wait is capped at 8 ms and
shortened for known guest deadlines and active asynchronous service polling.
The non-classic main pump with parked workers keeps its 1 ms retry.
The original experiment and its limited headless measurements are retained in
[implementation notes](history/IMPLEMENTATION-NOTES.md#history-message-pump).

## PocketPC Preset ID

See the [settings reference](OPTIONS.md#misc-and-device-identity) for the override
and the [runtime DEVICE_ID contract](WINCE-RUNTIME.md#pocketpc-device-identity)
for IOCTL behavior.

## Optional executable ARM diagnostics

Use the [HARDWARE DIAG build and test commands](BUILD.md#validation) for
fixture-dependent ARM suites and frontend runner checks.

## Always-on execution optimizations

The optimizations below are active by default on desktop, Steam Deck and
Android. Legacy `optimizations` JSON members are ignored and dropped on save.
These paths preserve the emulated CPU speed, FPS limit and FPS counter.

| Optimization | Fixed behavior |
| --- | --- |
| Fast memory access | Repeated writes to private RAM without translated code use the fast path. Permissions, hooks, shared-memory handling and code invalidation still apply. |
| Extended memory translation cache | Start with 4,096 entries and use a 4,096-entry resize floor. Allocation failure handling is preserved. |
| Responsive thread scheduling | Recheck ready guest workers promptly when the main thread blocks in `GetMessageW`, using the existing wait continuation. |
| Extended jump cache | Always use the build's full jump cache, consistently for lookup, insertion and invalidation. Standard builds have 65,536 entries. |
| Batched image page loading | Deferred image accesses always use the batch materializer, retaining page budgets, permissions and unload behavior. |
| Guarded ARM scalar floating point | Emit native VADD/VSUB/VMUL in F32 and F64 on x86-64 with AVX and AArch64 hosts, using complete VFP helpers outside the checked domain or on unsupported hosts. |
| Block-local ARM VFP forwarding | Reuse exact S0-S31 store values within a basic block while retaining architectural stores; invalidate on calls, control flow, guest memory operations, opaque writes and source reassignment. |

Scalar F32/F64 arithmetic checks guest nearest-even rounding, an already-set
sticky inexact flag and compatible host FP controls on every operation. Only normal
finite inputs and normal results strictly above the minimum-normal boundary
of their own format use native arithmetic. NaNs, infinities, signed zeros,
subnormals, underflow,
overflow and other rounding/control cases use the complete helper with the
original operands. Addition, subtraction and multiplication remain separate,
never fused. Double-precision operations retain all 64 bits; they are never
narrowed to single precision.
Subtraction retains the original operand order; cancellation and signed-zero
results use the complete subtraction helper.
Host control checks read the current settings without modifying them. The
forwarding pass has translation-only bookkeeping and keeps no state across
blocks, processes or snapshots.

**Experimental VFP fast mode** is a per-engine opt-in. On compatible x86-64 AVX
and AArch64 hosts, it skips the guest rounding, operand, result and exception
checks for VADD/VSUB/VMUL, and emits the same operations for VMLA/VMLS/VNMLA/VNMLS
and VNMUL. It emits native VDIV and VSQRT in both precisions. Multiply-accumulate
keeps two operations in order and preserves both rounding points. The host control check, fallback helpers, architectural VFP
access checks and guest memory permissions still apply. The mode applies on
launch, leaves MIPS unchanged and participates in native snapshot compatibility
without changing the snapshot format. VABS/VNEG use exact sign-bit operations
in both modes.

The old private Unicorn optimization control, conservative RAM flag, legacy jump
execution/helper routines and message-pump specialization have been removed.

MIPS uses the virtual TLB for flat process mappings when Unicorn accepts
PocketHLE-Reborn's private mapping-only callback contract. The callback resolves page
permissions without restoring guest branch state during a successful refill.
Faults still restore the faulting instruction state, and MIPS page permissions
remain explicit. Kernel segments, including the cached and uncached aliases
of physical memory, still use architectural translation. Older native
libraries fall back to the architectural TLB for all addresses.
Set `POCKETHLE_CPU_TLB=1` before launch to force that fallback for diagnosis.
ARM-only direct block chaining and lazy image paging remain architecture-guarded.

`POCKETHLE_JUMP_CACHE_BITS=12`, `14` or `16` remains a build-time cache capacity,
not a runtime switch.

Translation-block lookup uses the RAM offset already stored in the I/O TLB
(IOTLB) for Unicorn-owned memory. The offset follows the TLB entry through
victim swaps and refills. Externally supplied memory keeps the host-pointer
lookup because multiple mappings can share the same backing.

### Focused validation

`tools/tests/unicorn-optimizations.c` verifies the fixed native path, including
memory hooks, write protection, self-modifying code and shared host-RAM aliases.
Its header contains a standalone build command. Rust CPU tests cover the ARM
virtual-TLB integration, MIPS execution and image-page lifecycle/budget behavior.
Configuration tests verify that old optimization switches are discarded.

`crates/pocket-kernel/tests/scalar_f32.rs` and `scalar_f64.rs` cover scalar
result/exception edges,
in-block FPSCR changes and register-forwarding boundaries. Run it with
`cargo test -p pocket-kernel --no-default-features --features unicorn-tests --test scalar_f32 --test scalar_f64`.

### Retained ARM-specific optimizations

These are architecture-guarded fast paths, not user switches:

- Recompute dynamic ARM/Thumb/IT/VFP inputs for the ARM TB lookup key; retain
  fallback for XScale, M-profile, debugging and AArch64 states. Pack disjoint
  dynamic fields with unsigned masks and one merge into the cached flags;
  preserve the original OR-only VFPEN handling. Do not cache dynamic CPU state.
  `tools/tests/unicorn-tb-state.c` checks repeated same-PC execution across
  VFP enable/disable, scalar stride and Thumb IT-state changes.
- Use the finite normal float32-to-int32 truncation fast path only in its checked
  magnitude range, preserving inexact flags and generic exceptional/boundary cases.
- Permit inter-page direct ARM chaining only after the identity virtual-TLB
  contract is installed. TLB-mode changes clear the contract and flush blocks.
  CPU-TLB fallback and indirect calls keep their established behavior.
- When translation re-arms write detection, walk the primary and victim tables
  for each MMU mode populated since its last full flush. The existing TLB
  population mask skips empty tables and retains checks for backing aliases.
- Keep Win64 link/unlink pointer atomics 64-bit. Preserve guest-code store,
  permissions, unmap/remap and explicit host-code invalidation requirements.

- Keep bounded ARM memory helpers in guest code. `memcpy` and `memmove`
  handle up to 16 bytes and use a word-copy path for aligned 32-, 48- and
  64-byte blocks. The larger fast path handles overlap in either direction.
  Alignment failures, page-boundary cases, framebuffer destinations and
  other sizes use the hooked host tail with the original arguments. Small
  `memset` operations also use a bounded guest path.
- For host-side CRT `memset`, Unicorn prepares the full destination and
  checks that it is mapped before splitting fills of 256 KiB or more into
  128 KiB writes. This keeps a single large fill from growing the reusable
  scratch buffer to the size of the destination. CRT byte searches and
  comparisons stop at the first result and read at most one page at a time.
  Full copies can still grow the buffer. Preserve host write semantics, including
  deferred image and framebuffer handling, when changing this path.
- On x86-64 hosts translating ARM32, emit the common stop check in translated
  code. Test both the CPU-local exit flag and Unicorn's persistent stop
  request. Actual exits still call the helper with a return address in the
  translated block so Unicorn can restore the guest PC. The helper keeps
  its own common return path separate from exit handling. Other host
  backends keep the ordinary helper call.

The private 0x5049 identity-mapping control is a retained optimization contract;
the temporary 0x5048 profiling control, timing fields, sampling module and
Cpu::take_backend_diagnostics are not production dependencies. Rejected division
lowering and cache/hash experiments are not retained optimizations.

Historical synthetic gains and original validation counts are recorded in
[implementation notes](history/IMPLEMENTATION-NOTES.md#history-cpu). They are not a
promise of the same speedup on games, Windows, Android or MIPS.

### WinCE heap free-list coalescing

The free list remains sorted by guest address and allocations keep first-fit
order. Freeing a block merges only its immediate neighbours in the usual
coalesced list. Adding a separately mapped arena can leave adjacent entries,
so the next free retains the full coalescing pass in place. Page accounting,
allocation addresses and guest-visible zero filling keep their established
behavior.

[Local Electopia and GLBenchmark measurements](history/VALIDATION.md#electopia-and-glbenchmark-optimization-validation)
record the workload, renderer and experimental variants used during development.

### Code-hook lookup cache

The bundled Unicorn engine caches the first and last matching code-hook list
nodes for repeated guest addresses. It retains registration order and the
existing bounds/deletion checks. Hook addition, deletion and deferred cleanup
invalidate the cache. A hook that mutates the list during its callback resumes
the original traversal rather than skipping newly appended hooks.

The cache is per engine, has 256 entries and is used only for non-sentinel code
notifications with at least 16 code hooks. Smaller lists, other hook types and
instruction-counter sentinel notifications retain the ordinary traversal. Full
64-bit addresses and generations are checked; hash collisions cause a lookup,
never a callback substitution. Nested callbacks use local bounds so a colliding
inner lookup cannot replace the outer notification's remaining hooks.

This changes host lookup work, not ARM arithmetic, translated-block validity,
thread scheduling, guest timing or the presentation policy. It applies without
application detection or settings. Storage costs 8 KiB per engine on 64-bit
hosts (6 KiB with 32-bit pointers). Cold lookups can do more work than the old
stop-at-first-callback walk; repeated import/helper addresses are the target.

`tools/tests/unicorn-code-hooks.c` checks registration order, overlapping hooks,
callback-time insertion/deletion, stop requests, deletion/re-registration, count
mode, Thumb IT, wildcard hooks, independent engines, nested execution, full-width
address collisions, AArch64 and MIPS. Its throughput test checks the same number
of callbacks and is not a prediction of application FPS.

Historical Q3CE measurements and their original validation limits are retained
in [the validation archive](history/VALIDATION.md#q3ce-validation-2026-11-07).

### Graphics paths

See the [NV combiner optimizations](GPU.md#nv-combiner-execution),
[native paint pacing](GPU.md#fps-and-frame-limits) and
[paint checkpoint ownership](SNAPSHOT-WINCE-FORMAT.md#window-layout-control-and-paint-records).

## Reference resources

This document collects external resources that are useful when working on
PocketHLE-Reborn — Windows Mobile / Pocket PC emulators, SDKs, and the relevant ARM
and PE/COFF specifications.

The links here are **for reference only**. Nothing in this repository
distributes any Microsoft binary, SDK or game asset. Users have to supply
their own legally obtained copies.

### Microsoft emulators and SDKs

These images / installers contain official Microsoft device emulators and
Pocket PC / Windows Mobile SDKs that are useful for cross-checking PocketHLE-Reborn's
behaviour against the real platform (e.g. running the same `.cab` inside the
official Microsoft Device Emulator and comparing API behaviour).

- Microsoft ARM WinCE 6 Emulator (+ random apps):
  <https://archive.org/details/win-ce-6-emulator>
- Microsoft Windows Mobile 2003 SE SDK with emulator:
  <https://archive.org/details/PocketPC2003SDK>
- Microsoft Windows Mobile 5 SDK with emulator:
  <https://archive.org/details/WindowsMobile5.0PocketPCSDKAndEmulator>
- Microsoft Windows Mobile 6.1 emulator:
  <https://archive.org/details/WM614Emulator>
- Microsoft Windows Mobile 6.5 Developer Toolkit:
  <https://legacyupdate.net/download-center/download/17284/windows-mobile-6.5-developer-tool-kit>
- Microsoft x86 WinCE 5 Emulator:
  <https://archive.org/details/win-ce-5-emulator-fixed>
- Windows CE Platform SDK (H/PC) 2.0 02/98:
  <https://archive.org/details/MPLATSDK.20>

### ARM architecture

PocketHLE-Reborn runs ARMv4T / ARMv5TE code (the variants supported by Pocket PC
2002, 2003 and Windows Mobile 5/6 devices). Pocket PC 2003 binaries make
heavy use of the Thumb instruction set, so both manuals matter.

- ARM Architecture Reference Manual (ARMv5TE):
  <https://developer.arm.com/documentation/ddi0100/latest>
- Thumb instruction set (PPC2003 code uses Thumb extensively):
  <https://developer.arm.com/documentation/ddi0210/latest>
- Calling convention / ABI overview (AAPCS for WinCE — note: differs slightly
  from Linux EABI):
  <https://learn.microsoft.com/en-us/cpp/build/overview-of-arm-abi-conventions>

### PE / COFF on ARM WinCE

PocketHLE-Reborn distinguishes ARM (`0x01C0`), THUMB (`0x01C2`) and ARMNT (`0x01C4`)
PE machine tags. A machine tag alone does not determine the instruction mode
of every function; preserve entry-point and interworking handling.

- PE / COFF specification (includes `IMAGE_FILE_MACHINE_ARM = 0x01C0`):
  <https://learn.microsoft.com/en-us/windows/win32/debug/pe-format>

### Graphics and UI primary sources

- [Khronos OpenGL ES registry](https://registry.khronos.org/OpenGL/index_es.php):
  use the applicable ES 1.0/1.1 specification and extension contracts; a vendor
  driver's observed behavior is separate compatibility evidence.
- [egui 0.27.2 published source](https://docs.rs/crate/egui/0.27.2/source/):
  inspect the pinned version rather than assuming current egui APIs match it.
- [CERF design comparison](history/IMPLEMENTATION-NOTES.md#history-cerf): retained HLE
  boundaries, VFS ideas and features explicitly not adopted.

These links identify sources, not a claim that they were all fetched or verified
online during this documentation-only review. No SDK/game/driver binaries are
added by this change.

## MFC file and GDI object ownership

See [MFC bridge](MFC.md) for the verified CE3 ARM layout, registered exports,
allocation/handle ownership and partial-support boundary. Additional ordinal
names come from the same export tables as their handlers. Ordinary CFile opens
must not set the VFS append flag. Pattern brushes own pixel copies independently
of source bitmap handles; paint operations share the existing GDI authority and
clipping paths. Their pixels and DC origins belong to the independently versioned
GDI record `0x0501` in the [WinCE snapshot registry](SNAPSHOT-WINCE-FORMAT.md#permanent-record-registry).

### Host motion mapping ownership

See [physical accelerometer mapping](FRONTENDS.md#physical-accelerometer-mapping)
for the shared input owner and snapshot boundary.

### WinCE snapshot schema evolution

Use the [WinCE record format and evolution contract](SNAPSHOT-WINCE-FORMAT.md#evolution-contract)
for record IDs, scoped migrations and compatibility tests.

### DLL thread notification opt-outs

See [DLL lifecycle notifications](WINCE-RUNTIME.md#dll-lifecycle-notifications)
for `DisableThreadLibraryCalls`, the guest error contract and snapshot ownership.

### WinCE image runtime

See the [WinCE image runtime](WINCE-RUNTIME.md) for image loading, memory,
exceptions, VFS, native COM and device services.
