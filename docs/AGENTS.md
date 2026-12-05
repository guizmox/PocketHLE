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

GLES may render on the host GPU or the software backend. Host rendering and host
presentation are separate decisions. A GPU renderer can legitimately present CPU
pixels; GPU_SHARED describes shared-texture presentation, not instruction execution.
GAPI, DirectDraw and GDI remain distinct entry paths with their own publication
boundaries. Onscreen EGL swaps publish images; offscreen operations do not become
onscreen frames merely because they synchronize.

A mapped GAPI pointer does not require immediate GPU readback on the supported
ARM identity virtual-TLB path. Preserve deferred providers, immutable leases,
fences, permission checks and authority epochs. Real guest/HLE reads and partial
writes materialize as required; real GDI changes must win over older GPU images.
Unsupported layouts/backends retain the eager path. Hidden or unchanged controls
must not acquire CPU write authority. See [GPU.md](GPU.md#authority-and-lifetimes).

Do not derive displayed FPS from frame_counter, API calls, scheduler slices or
submission telemetry. See [GPU.md](GPU.md#fps-and-frame-limits).

## 1. Non-negotiable invariants

Violating any of these breaks games that currently work. They are listed
first because they are the ones most often broken by a plausible-looking
refactor.

1. **Dispatcher keys always carry the `.dll` suffix, lower-cased.**
   Handler keys look like `("coredll.dll", "MessageBoxW")`. Four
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


## 2. Crate graph

Dependencies point downward; nothing below depends on anything above.

```
frontends/  pocket-cli      pocket-desktop (egui)   pocket-android-jni
                  \                |                      /
                   +-------- pocket-core -----------------+   orchestration:
                                  |                          load, run loop, frames
                   +--------------+----------------+
                   |              |                |
            pocket-winceapi  pocket-kernel   pocket-library
            (guest DLL         (state,         (game catalog,
             surface)           memory map,     install metadata)
                   |            run loop)
                   |              |      \
            pocket-gles     pocket-cpu    pocket-pe --- pocket-cab
            (GL backends)   (Unicorn)     (PE32 loader)  (installers)
```

| Crate | Responsibility |
| --- | --- |
| `pocket-cab` | Extracts CAB, InstallShield and zip installers; decides which install directories to mount. |
| `pocket-pe` | Parses and lays out PE32 images; collects imports, exports, resources, icons. Detects managed (.NET CF) images. |
| `pocket-cpu` | `Cpu` trait over two backends: `stub` (trace-only) and `unicorn` (Unicorn Engine 2). |
| `pocket-kernel` | The address space, `KernelState`, thunk/IAT machinery, the run loop, and host subsystems: VFS, registry, framebuffer, GDI, GAPI, audio, fonts, message boxes, native thunks. |
| `pocket-winceapi` | The guest-facing API surface. One module per emulated DLL; registers handlers into `WinCeDispatcher`. |
| `pocket-gles` | OpenGL ES 1.x emulation with software and native GPU backends: geometry, rasterization, textures, fixed-point and matrix math. Host-side only — knows nothing about guest memory. |
| `pocket-core` | Wires loader + CPU + kernel + dispatcher into an `Emulator` the frontends drive. |
| `pocket-session` | Shared Desktop/Android snapshot commands, verified restore targets, compatibility policy, capture rendezvous, child-job lifecycle and cold device restore. UI/JNI and presentation remain in frontend adapters. |
| `pocket-snapshot` | Bounded bincode/zlib streams and buffered I/O for native and managed payloads. No kernel, GPU, game catalogue or frontend dependency; state schemas belong to their owners. |
| `pocket-netcf` | Executes supported Compact Framework IL and adapts managed APIs to shared host services. |
| `pocket-library` | Game catalog: identifies titles, tracks install state and per-game metadata. |

Frontends: `pocket-cli` (headless, scriptable — the one to use for
debugging), `pocket-desktop` (egui), `pocket-android-jni` plus the Kotlin
app in `pocket-android`.


## 3. The guest address space

Every constant below lives in `crates/pocket-kernel/src/lib.rs`. The map
is fixed, not discovered — a game that hard-codes an address is relying on
these exact values.

| Region | Base | Size / stride | Purpose |
| --- | --- | --- | --- |
| Slot 0 alias | `0x0001_0000` | `0x0002_0000` | `SLOT_ALIAS_BASE`. WinCE ran the active process aliased into slot 0; images based at `0x0001_0000` are mapped here *as well as* at their own base. |
| Module region | `0x3000_0000` | stride `0x0100_0000`, end `0x4000_0000` | `MODULE_REGION_BASE`. Where an image goes when its requested base is taken or unusable. 16 slots. |
| Heap | `0x5000_0000` | `0x0400_0000` | `HEAP_BASE` / `HEAP_SIZE`. Backs `malloc`, `LocalAlloc`, `VirtualAlloc`, `HeapAlloc` — one bump/free allocator, not per-heap. |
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
`map_into_with_executable_heap` in `crates/pocket-kernel/src/lib.rs`. It includes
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

WinCE `coredll`, `aygshell` and the GLES libraries are frequently imported
**by ordinal**, with no name in the import directory at all. The ordinal →
name tables are JSON data files, not code:
`crates/pocket-winceapi/data/coredll-ordinals.json`,
`aygshell-ordinals.json`, and `crates/pocket-gles/data/`
`libgles_cl-ordinals.json` / `libgles_cm-ordinals.json`. A game whose
imports all show as `ord NNN` in the trace is missing an entry here, not a
handler.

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
paint requests are one-shot. Input and ordinary posted traffic retain priority.
The shared GDI state owns region rectangles, and DispatchMessage continuation
frames retain the dispatched message ID. A GAPI repaint within WM_PAINT follows
the unpaced GDI update path; it does not spend another game-frame deadline or
increment the completed game-frame counter. Timer-driven and ordinary GXEndDraw
presentations keep their LCD pacing, including unchanged frames. Ultima exposed
both the missing retained update and the extra repaint synchronization.

The default differs by frontend, and this is the trap:

| Frontend | Budget |
| --- | --- |
| `pocket-cli` | **240 for most games** (`--message-budget`, `0` = unlimited); Cops & Robbers is auto-unlimited when the option is omitted |
| `pocket-desktop` | 0 — unlimited (`src/runner.rs`) |
| `pocket-android-jni` | 0 — unlimited (`src/runner.rs`) |

Cops & Robbers is the CLI exception: its GLU startup continues processing
messages past the 240-message cap. The cap sends `WM_QUIT` while the game is
still on its sound prompt, so the guest shuts down before its title/menu flow
and leaves `frame_counter` at 1. When the budget is omitted, the CLI detects
the game's installed module path and uses 0 (unlimited); an explicit
`--message-budget` still takes precedence. Other games keep the bounded 240
default, and the tap helper omits the flag unless the user supplies it.

**Frames stopping is not automatically a graphics bug.** Call of Duty 2
exhausts the 240-message budget during its menu fade-in, around frame 6.
It then saves `profiles.dat`, tears down GL and audio, and calls
`ExitProcess(0x42)` — a shutdown indistinguishable in the trace from the
user choosing Quit. Under `--message-budget 0` the same build keeps
rendering indefinitely, with non-black content growing monotonically as
the menu fades in.

So: when a game stops producing frames mid-load but exits *cleanly*, re-run
with `--message-budget 0` before touching anything else. If that fixes it,
the emulator was working and the CLI's cap was the whole story. The
default stays at 240 deliberately — it keeps headless and CI runs bounded.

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

**Held keys repeat here, not in the frontends.** A frontend reports an
edge — key down, later key up — but a guest that samples input by polling
for `WM_KEYDOWN` sees one message and treats the key as tapped, which is
why menus navigated fine and nothing was playable. `key_repeat_if_due`
(`coredll.rs`) fabricates a `WM_KEYDOWN` with lParam bit 30 (the
"previous state was down" auto-repeat flag) for each key in
`KernelState::held_keys`, after `KEY_REPEAT_DELAY_MS` = 400 and then every
`KEY_REPEAT_INTERVAL_MS` = 33, round-robin across the held set so two
held direction keys both keep arriving. The delay is Windows' own default
keyboard delay (`SPI_GETKEYBOARDDELAY` setting 1) and has to be that
long: JumpyBall steps its menu one row per `WM_KEYDOWN`, does not filter
the auto-repeat flag, and never polls `GetAsyncKeyState` — a trace of a
whole session shows `GXGetDefaultKeys` and nothing else — so every repeat
is another row. A deliberate tap on a keyboard or an on-screen D-pad
lasts 100-250 ms, which the earlier 120 ms delay turned into the two or
three rows of overshoot users reported. Removing the repeat instead is
not an option: with it gone, holding a direction did nothing at all in
that game. It is ordered after real and
posted messages and before the synthetic pump, and is suppressed entirely
while the guest has any built-in control (`kernel.controls`), whose own
`WM_KEYDOWN` handling would double up. `GetKeyState` /
`GetAsyncKeyState` read `pressed_keys` and are unaffected — this exists
for the message-polling half of the input path.


## 9. Run loop

`pocket-core` drives fixed slices of guest execution. Each slice: run the
CPU until the slice budget is spent or a hook fires, refresh the User
KData tick fields, then `sync_guest_framebuffer`. `--max-slices` bounds
the run (checked at `crates/pocket-kernel/src/lib.rs`); `--max-frames`
bounds the frames captured. A `Halt` outcome ends the loop immediately.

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

`retire_wave_buffer` must deliver **every** `WaveCallbackKind`, including
`Event`, which signals the event rather than calling anything. That event
is typically a mixer thread's only back-pressure: leave it clear and the
wait falls through, the thread refills as fast as the CPU allows, never
yields, and the renderer never runs again. Toy Golf hung this way with
1,036,104 `waveOutWrite` calls and exactly one thread switch.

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

`AudioEngine` (`crates/pocket-kernel/src/audio.rs`) is fed by two
independent paths that mix together. Which one a game uses decides where
a silence bug lives.

The WinMM mixer API exposes one virtual PCM mixer with a speaker destination,
a connected stereo wave-output source and volume control. The implementation
is `coredll/mixer.rs`: device enumeration, ID/open/close, capabilities, line and
control queries, and volume get/set include the ANSI/wide aliases. Mixer handles
are separate from wave handles and work with or without the optional HMIXER
flag. ONEBYID ignores dwLineID; TARGETTYPE validates the requested wave-device
caps. Volume uses the existing AudioEngine wave-device volume for current and
future streams, never the host system volume. MMRESULT failures preserve
GetLastError. Physical/input/MIDI mixers and callbacks are not advertised.

**`waveOut` (`coredll`).** The guest decodes audio itself and hands over
finished PCM. `waveOutWrite` → `push_wave_samples`. This is a *stream*: the
guest owns timing and back-pressure, so `CALLBACK_EVENT` must really
signal or the mixer thread spins (§10).

Host callback blocks are part of the refill latency. Stuntcar Extreme submits
8192-byte stereo 16-bit buffers at 22050 Hz with CALLBACK_EVENT: each holds
2048 frames / 92.9 ms. A simulated 100 ms host callback reproduces the uploaded
PCM's 7.1 ms holes every 100 ms. Several returned buffers previously collapsed
into one signal on its auto-reset callback event. Keep subsequent driver
notifications in WaveOutState.event_done while that event is signalled, then
deliver them separately during retirement service once the event is clear.
WHDR_DONE still follows actual sample consumption. Ordinary SetEvent remains
binary; manual-reset callback events retain their existing coalescing behavior.
Discard undelivered entries when their wave device closes or event disappears.
The native Stuntcar simulation no longer has those periodic holes even with
100 ms host blocks; retain the batched completion regression test.

Use the driver's default CPAL buffer size. The earlier 10 ms request did not
resolve the Windows report and is removed. Never repeat samples, change
playback speed, retire headers early or add a game-name exception.
The temporary host callback probe was removed after Windows validation of
the event-completion correction. No diagnostic environment flag remains.

*Buffer completion is not a message-pump event.* On WinCE the driver's
own thread reports a drained buffer, so a game may wait for one without
pumping messages — and games do. Zuma's sound engine stops a stream by
setting a request byte and spinning on `Sleep(0)` until its
`waveOutProc` sets an acknowledgement byte (`ZumaPPC.exe` 1.50: the spin
is at `0x000e80e8`, the acknowledgement at `0x000e896c`), which means the
loop can only end if a buffer-done callback is delivered *from inside
`Sleep`*. `service_wave_out` therefore runs from three places —
`waveOutWrite`, the message pump, and `Sleep` — the three points where a
guest hands the CPU back. Before `Sleep` was one of them the game wedged
at 100% CPU on shutdown, after nine to eighty frames, which reads as
catastrophic performance rather than as a hang.

`CALLBACK_FUNCTION` delivery re-enters the guest, so the detour has to
survive the callback calling an API that also delivers callbacks —
Zuma's `waveOutProc` calls `Sleep(0)` before acknowledging. As in
`create_window_ex_w`, SP discriminates: a nested call runs on a
deeper stack, and only SP back at the saved value less
`WAVE_PROC_STACK_BYTES` (the reserved fifth argument) means
`waveOutProc` has really returned. Restoring on the nested call would
move SP out from under the running callback.

**HSS (`hss.dll`).** Hekkus Sound System is a freeware C++ mixer bundled
with a great many Pocket PC games. The guest hands over a filename, memory
buffer or PE resource and expects the library to decode it, so `crates/pocket-winceapi/src/hss.rs`
owns a decoder for both formats HSS accepts: PCM `.wav` for effects and
Protracker modules for music. Games commonly rename modules to `.tkm`, so
`decode_clip` tries both decoders against the *content* — the extension
is not load-bearing on a device and it isn't here either.

Native HSS `open` and successful `load` return zero, not a boolean. A second
`open` on the same live speaker returns -2 and preserves the existing mixer.
Failed loads return negative errors and release the previous clip; playback
returns a channel index, including zero for the first music channel. Do not
change these conventions to accommodate a caller's mistaken boolean check.

The HINSTANCE/resource-ID load overloads select named WAVE (effects) or PTMOD
(music) in that module, using the low 16 bits of the resource ID. Missing IDs
must fail rather than selecting a nearby resource or searching another module.
Resource and memory loads do not cache decoded bytes by mutable addresses.
Speaker suspend/resume affects only that speaker's voice groups and freezes
channel position without losing individual pauses; new voices also respect
suspension. Close/destruction stops only that speaker and permits reopening.
These paths share the existing WAV/ADPCM and MOD decoders and host mixer on
Android and desktop; they do not globally pause unrelated waveOut playback.

The supplied Yeti OGL EXE retries a successful zero-return open; rejecting that
second open with the real -2 lets it proceed to its resource loads. Its PTMOD
102 exists and starts music. Its requested WAVE IDs 112..120 are absent from
that EXE (the actual WAVE IDs are 101, 102 and 104..110). This is not an emulator
license to remap IDs or modify the game: missing effects still require matching
application resources. Use the original binary and verify actual mixed PCM,
not just a successful load or a CLI built without an audio device.

HSS is C++ methods, so every handler takes `this` in `r0`. The guest-side
object is opaque: whatever the real `hss.dll` would have written there, we
never write. All state is host-side in `HssState`, keyed by that pointer.

Two mangled-name traps, both of which cost a whole debugging session on
JumpyBall:

* `load` is overloaded. `?load@hssSound@@QAAHPBG@Z` takes
  `const wchar_t*`; `?load@hssSound@@QAAHPAX_N@Z` takes `void*, bool`.
  Registering one is not registering the other.
* The volumes are setter/getter *pairs* that differ only in the mangled
  signature — `?volumeSounds@hssSpeaker@@QAAXI@Z` sets,
  `?volumeSounds@hssSpeaker@@QAAIXZ` gets. JumpyBall calls both halves
  and reads back what it wrote.

A stub that returns success for a name the game does import is worse than
no stub: the game proceeds as though it has audio and there is no warning
in the trace to find.

**The Protracker renderer** is `crates/pocket-kernel/src/tracker.rs` —
`Module::parse` then `Module::render(rate, max_seconds)`, no
guest-memory awareness, so it is testable on its own. Two things it must
get right that are easy to get wrong:

* The sample number is split across two nibbles — high in cell byte 0,
  low in the *high* nibble of byte 2. Getting this wrong selects an empty
  slot and renders silence.
* Source samples carry a large DC offset (means of +65 to +99 out of
  ±128 in JumpyBall's tracks). An Amiga's AC-coupled output discarded it;
  a modern DAC will not. The DC blocker on the mix bus is why music does
  not arrive as a thump — don't remove it.

Modules render once at load, not on the audio callback: measured at
0.04–0.05 s per 30 s of audio in release. `MODULE_SECONDS` is
deliberately generous so the renderer stops on the *order table* rather
than the clock — a song cut short puts the loop seam mid-phrase, which is
far more audible than the memory costs. Decodes are cached by path
behind an `Arc`, because a game re-loads the same track into a fresh
object on every level change.

**Voice groups.** `play_voice_with` takes `VoiceParams { looped, group,
volume }`. The groups exist so `stopMusics` can silence music without
cutting the sound effects that are still playing — JumpyBall calls it on
every level change. Voice mixing is shared by CPAL and Android's `AudioTap`:
each voice retains its own sample rate and channel count and is resampled to the
output format.
Do not route PlaySound/HSS voices through the untyped legacy PCM ring. Fade
alternates 22050 Hz menu effects and 8000 Hz sounds; interpreting both at the
first announced output rate changes pitch and duration after a menu transition.
Looping, gain, group pause/stop and channel configuration use the same mixer on
both outputs. A waveOut-only flush preserves the output format while independent
voices remain. Full engine flush clears those voices as well.

The regression tests exercise the Android pull path without a physical device:
repeat an effect after a lower-rate clip, mix mono/stereo sources and waveOut,
preview without consumption, and preserve loop/group controls and cleanup.
Source capture alone cannot validate this: it records each clip's input format,
whereas the defect was in the samples delivered at the announced output rate.

**`--dump-audio-to` records at submission time**, inside
`add_voice`/`push_samples` — not as a real-time mixdown. A capture WAV
therefore shows what the guest *submitted*, in submission order, and its
header takes the format of the first clip seen. A game that starts four
tracks over an 8-frame run yields a capture of four full-length tracks
laid end to end — 499 seconds of WAV. This is the right tool for "did
any PCM reach the engine", and the wrong tool for "what would a user
hear".

**A capture proves submission, not audibility.** The two questions come
apart, and "the WAV looks fine but there is no sound" is the normal way
an audio bug presents. The host side is `run_audio_worker`, and *every*
one of its failure paths — no default device, `default_output_config`
failing, an unsupported sample format, `build_output_stream` failing,
`stream.play()` failing, the thread failing to spawn, or the
`audio-cpal` feature being off — leaves the run silent while the guest
carries on submitting samples and noticing nothing. They all log at
`warn` for that reason: a silent run is a user-visible failure, not a
detail. The one line that confirms real output is

```
AudioEngine: opened "<device>" at 44100 Hz / 2 ch (F32)
```

If that line is absent, the problem is the host device, not the decoder.

**The desktop GUI has no console on Windows.** `main.rs` is built with
`windows_subsystem = "windows"` so launching it does not flash up a
terminal, which also means stderr goes nowhere and log output reaches
nobody. It therefore tees `log` to `<library root>/pockethle-gui.log`,
truncated per launch. When diagnosing "no sound in the GUI but the CLI
is fine", read that file first — and prefer reproducing through the CLI,
which has a console and takes the same code path.


## 14. Working on this repo

```bash
cargo build --release -p pocket-cli --features unicorn   # → target/release/pockethle
cargo test --workspace
cargo clippy --workspace --all-targets

# CeGCC smoke test — expect zero "unimplemented call" warnings
./target/release/pockethle -v run hello.exe --cpu unicorn --max-slices 5000 \
  --key 3:enter --dump-frames-to /tmp/hello-frames --max-frames 6

# A GLES game, with the message cap lifted
./target/release/pockethle -v run /tmp/cod2-install/cod2_gles.exe \
  --rom-dir /tmp/cod2-install \
  --module-path '\Program Files\COD2\cod2_gles.exe' \
  --key 1:enter --key 2:enter --key 3:enter \
  --message-budget 0 \
  --dump-frames-to /tmp/cod2-unlimited --max-frames 40 \
  --max-slices 40000000
```

Diagnose in this order — cheapest first, and each step rules out the ones
below it:

1. Did it exit cleanly? Re-run with `--message-budget 0` (§8).
2. Any "unimplemented call" warnings? Those are missing handlers, or a
   missing ordinal-table entry if the names show as `ord NNN` (§5).
3. `frame_counter=0` with no errors? A presentation problem, not a CPU
   one ([graphics contract](GPU.md#rendering-and-presentation)). If `GetClassInfoW` succeeds for an unregistered app class and
   `CreateWindowExW` reports `wndproc=0`, fix that false class hit before
   changing the message pump. Mini-Dogfight 1.5 also stores fullscreen GUI
   dimensions as `100%`; `_wtol` must parse the numeric prefix or its
   `StretchBlt` destination becomes 0x0 and the menu stays black.
4. A high counter with identical captures is an attribution clue, not proof
   of a bug. Separate valid repeated presentations from invalidation/no-op
   publication, inspect image identities, and thin captures if necessary.
5. Hangs with one thread doing all the work? A missing wake-up, not a
   slow CPU. Count "scheduling worker" lines in the trace (§10).
6. Does the game map both GAPI and GL? Check coherence between the published
   EGL image and mapped guest memory, including the deferred provider.
7. Only then read guest disassembly.

Conventions:

* Match the surrounding comment density. Comments here explain *why a
  game needs this*, naming the title — that is what makes them worth
  keeping.
* Fix a shared wrong assumption at the boundary where the data enters, not
  in each consumer.
* Write the regression test so that reverting the fix fails it. Name it
  after the behaviour, not the function.
* Frames that prove a fix go in `proof/<game>/` with a short README. Note
  that COD2's framebuffer needs a 90° rotation to be read right-side up.
* No credentials, keys or tokens in anything written, logged or committed.
* Do not commit unless asked, and never push directly to the target
  branch — changes go through a Pull Request.

**Legacy CAB install roots are component-wise common ancestors.** Some
MSCE cabinets put every file in subdirectories (`bin/`, `resources/GUI/`,
`resources/scenes/`) and contain no file directly in the install root.
Inferring the root only from directories that contain a file yields
`None`; materialization then falls back to basenames and resource
`FindFirstFileW` searches fail. Keep this behavior pinned by
`nested_install_subdirectories_share_their_true_root` in `pocket-cab`.



## 15. Image and thread memory lifetimes

Guest bitmap deletion can be deferred while a live or saved DC still selects
the bitmap. Old SDL GAPI builds, including Xrick's SDL.dll, delete their paint
bitmap before deleting the DC. Accept this request while retaining the bitmap
and guest DIB pixels, then reclaim both after the last DC reference is released.
Stock and borrowed DirectDraw bitmaps retain their existing ownership rules.
The set of pending bitmap deletions is serialized directly with GDI state.
GDI snapshot field version 2 includes this state.

The ARM EXE loader reserves CPU image pages, completes aliases and IAT
fixups, then discards the section payloads in Process.image. That object
retains section metadata; resources move to KernelState.resources. The CPU
keeps backing bytes only for pages not yet committed; see §19. MIPS and
CPU wrappers without deferred-page support retain the eager fallback.

Runtime modules retain their exact section and thunk mappings in
`LoadedModule.resident_regions`. `FreeLibrary` decrements the load count;
the last reference calls `DllMain(base, DLL_PROCESS_DETACH, NULL)` before
unmapping and refunding resident RAM. A rejected PROCESS_ATTACH and partial
mapping failures also release their mappings. Module slots are reused, so
CPU hooks, execution/permission history, translated code and dispatcher
cache identities must not survive as stale state for another image.
Resource satellites carry an owner reference and are released with their
parent unless explicitly retained elsewhere. HLE system modules are pinned
for the process lifetime. Native dependencies are recursively bound and
retained through graph reachability, as described in §18.

Thread stack lifetime is separate from handle lifetime. Natural return,
`ExitThread` and `TerminateThread` release the stack; handles and exit codes
remain available to waits, duplicates and `GetExitCodeThread`. Private
stacks return to the already mapped heap arena and refund their resident
page charge. External stacks are unmapped and their address slots reused;
the main stack is unmapped when its thread exits even if workers continue.
Creation failures roll back their reservation. Keep the compatibility guard
pages and preserve the rule that CreateThread returns to its creator.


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

Window properties and deferred geometry use the process-owned `window_aux`
service, not a second window registry. Property keys copy UTF-16 names or retain
atom identifiers; values remain opaque borrowed guest handles. Window destruction
removes its properties without freeing those values. Begin/Defer/EndDeferWindowPos
share the existing SetWindowPos geometry, DC resize and repaint path. All requested
geometry is applied before entering guest notifications. Same-thread WM_SIZE and
WM_WINDOWPOSCHANGED callbacks remain synchronous and use `ce_notify` continuations;
HDWP scratch storage survives nested callbacks, scheduling and checkpoints.

HDWP blocks belong to USER until completion, cancellation, destruction of a
referenced window, thread exit or nonlocal unwind. Allocator APIs and clipboard
transfer reject these owned blocks. Quotas bound property names, batches and
positions. Unsupported cross-thread deferred layouts and asynchronous positioning
fail explicitly before committing geometry. They do not change the existing
standalone SetWindowPos behavior. See [snapshot owners](SNAPSHOTS.md#deferred-window-layouts)
and [GDI frame primitives](GPU.md#gdi-frame-primitives).

Numeric, tree and header controls share the existing input, text, geometry and
GDI services. Their guest notification packets are system-owned until callback
completion or unwind, including when a callback destroys its control. Preserve
scoped snapshot records and typed memory errors. See [Windows and common controls](WINCE-CONTROLS.md)
for supported messages, quotas and explicit exclusions.

Native carets and optional classic CE window decoration compose onto presentation
copies, never the guest framebuffer. Both GUI adapters and the CLI use the common
overlay stamp. Blink updates do not advance guest frame/IPS accounting. Classic
window geometry is explicitly enabled by an embedding; legacy game profiles keep
their current layout. Focus callbacks reuse WinCE guest continuation frames.
Command/rebar/status bars reuse existing controls, toolbar ownership and shell menu
services. Their caret/layout state lives in separate optional snapshot records;
never add it to the old GDI/control payloads. Client and non-client window DCs own
their backing bitmaps. Applications cannot replace, borrow or delete these
backings, or delete the DCs; window retirement releases them. A non-client DC merges
client-area writes back to the existing client DC at ReleaseDC.

LocalFree failure returns its input handle; HeapFree failure returns zero.
Size queries and realloc failures must set the calling thread's error and
preserve the original allocation. A failed realloc copy releases the new
reservation before propagating a CPU error. Reallocated tails follow the
existing zero-filled heap policy. This still uses one backing process heap;
independent HeapCreate arenas and movable local handles are not implemented.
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

Cross-process handle tests cover closure of the original and intermediate
aliases, parent teardown, retained shared state, final reference cleanup and
rejected use of closed aliases. They do not imply general concurrent process
execution or remote thread control, which remain outside the current model.

The guest diagnostic writes its report to `\Flash Disk\RAMTEST.TXT`, not
beside its executable on the read-only SD card. The Unicorn integration test
must use a read-only SD mount and writable Flash Disk, as the desktop runner does.



## 17. Native DLL thread and normal process notifications

`dll_lifecycle` retains registers, SP, FPSCR and the calling thread's error
while native DllMain runs through the dedicated return hook at 0xF0000008.
Do not use the descending worker-exit trampoline slots for callback returns.
Worker attach is delivered on its first execution before its entry point,
not from CreateThread. No retroactive attach is sent when LoadLibrary runs
on an existing thread. Attach visits executable DLLs in load order; clean
thread detach visits them in reverse order, on the exiting thread, before
its stack is reclaimed. Passive resource satellites receive no callbacks.
Callback return values for thread notifications and process detach are ignored.

ExitProcess and top-level EXE return deliver PROCESS_DETACH with a non-null
reserved argument. Explicit FreeLibrary keeps reserved NULL. All native DLLs
stay mapped until the entire process-detach sequence returns, then mappings,
thunks and RAM charges are released, regardless of remaining load references.
The calling stack survives until then too. Main ExitThread while workers remain
receives THREAD_DETACH; the last worker triggers process detach on its own
stack rather than attempting callbacks on the already released main stack.
Process exit does not send per-thread detach to the other live threads.

Forced TerminateThread suppresses its thread detach; TerminateProcess and the
CE implicit termination trap keep their forced teardown path without guest DLL
callbacks. Host Stop and slice-budget exhaustion are not normal process exit.
A callback sequence excludes scheduling other workers, and API-boundary
preemption does not interrupt it. A yielded worker callback retains its frame
until its owner resumes. Synchronizing across threads, recursively loading DLLs
or calling FreeLibrary from DllMain remains outside the documented safe usage
of the CE entry point; do not advertise those as supported loader behavior.

The shipped diagnostic checks callback reason/order, thread identity,
reserved arguments, FALSE return handling, saved error state, natural worker
return, ExitThread, termination of a suspended worker, and process cleanup.
Unicorn fixtures additionally cover explicit ExitProcess and the main-exits-first
case. The historical RAM fixture report covered 128 checks; DLLTEST.TXT receives its final PASS during
process detach, after the user dismisses the final message box.



## 18. Runtime native dependency graphs

LoadLibrary maps the complete native dependency graph before entering any
PROCESS_ATTACH callback. HLE imports retain their existing hooks; native
imports bind directly to relocated guest exports, by name or ordinal. Resolve
new dependencies beside the importing DLL first (case-insensitive filename),
then through the existing module search. Publish exports before traversing
imports so cycles bind without allocating duplicate copies. Native forwarder
exports remain rejected by prepare_runtime_module. Image page commitment follows §19.
ARM EXEs with imports into supplied native DLL data sections use the same
loader before entry. Bind their IAT slots and complete PROCESS_ATTACH before
executing the EXE. Native function-only imports retain lazy dispatch.

LoadedModule.dependencies stores unique native import edges. Its refcount
counts explicit LoadLibrary references, not imported edges. A dependency first
loaded by an import starts with zero explicit references. A cached explicit
LoadLibrary adds one, even when the module originally came from an import.
FreeLibrary collects modules unreachable from remaining explicit or main-image roots;
cycles are therefore reclaimed together without leaking reference counts.
Resource satellites retain their existing owner-reference contract.

New modules are ordered dependency-first (DFS postorder, with each cycle
visited once). PROCESS_ATTACH follows that order; normal detach reverses it.
Keep every collected mapping and initialized dependency resident until all
callbacks finish, then unmap and refund the whole unreachable group.
The attached flag excludes partially initialized modules from thread/process
notifications. On failed attach, only completed new attaches receive detach,
in reverse order, before releasing the entire new graph. Already resident
initialized dependencies survive a failed importer load.

Missing dependency returns error 126, missing export 127, rejected attach
1114. Mapping/binding failures roll back all images created by that load,
exports, hooks, resident RAM and the module-slot allocator; existing modules
are preserved. Do not turn unresolved native imports into successful HLE
stubs. DllMain recursive LoadLibrary/FreeLibrary usage remains outside the
supported CE entry-point contract described in §17.

The shipped ARM diagnostic checks direct imports, ordinal imports, shared
and explicitly retained dependencies, missing dependencies/exports, rejected
attach and circular imports. DEPTEST.TXT records and verifies the complete
attach/detach sequence and ends with DEPTEST_RESULT PASS. All three executable
exit variants verify this in addition to RAMTEST.TXT and DLLTEST.TXT.



## 19. Demand commitment of ARM image pages

Cpu::map_image_region reserves page-aligned image ranges and defers backend
storage. A cold page contains only its initialized backing bytes (or no bytes
for zero-fill) and its original protection. First guest fetch/read/write or
an HLE host read/write commits that page, restores initialized data and zeros
the rest, then discards the backing copy. Subsequent writes remain in the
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

The RAMTEST v5 image warms its own code/data before baseline measurements so
unrelated first-use pages cannot change an allocation/refund comparison.
pageprobe.dll separately tests cold code, initialized data, zero-fill, repeated
accesses, untouched tails, dirty-data persistence and unload/reload. The three
Unicorn process-exit variants still run all DLL lifecycle/dependency tests.



## 20. TLS context and API errors

TLS slot allocation is per process (64-bit bitmap); slot values are per thread.
The KData lpvTls pointer still addresses the active guest array at 0xFFFFCB00.
KernelState.tls_owner identifies that array's owner. On a context switch, save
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

`vfs_contract.rs` owns guest creation/share contracts, error results and volume
quotas. Keep `VfsShared` in the process launch context: open-description leases
and attributes must be shared by parent, child and duplicated handles. A lease
ends only when its last alias/export is dropped. Check share compatibility in
both directions; a denied open must not truncate or create a file.

Guest creation must not create missing parent directories. CRT append seeks to
EOF on every write, including after an explicit seek. Directory removal is real
and rejects nonempty directories. Rename must not overwrite a destination.
Respect the most specific mount and canonical path boundary, including read-only
overlays and symlinks. Find records carry the same attributes as attribute queries.
Extra attributes are shared session state, not persistent filesystem metadata.

VFS resolves exact paths across the eligible mounts before trying the recursive
fallback. A read-only mount lazily indexes candidates by ASCII-folded basename.
Only a matching basename can have a nonzero suffix score; apply the existing
suffix ranking, isolation and ambiguity checks within that bucket, retaining
filesystem traversal order. Toy Golf probes loose resources before reading its
CFL archive; a missing name must not rerank every asset on a full demo card.
Exact lookups and writable mounts continue to observe the live filesystem.
The index is a transient host cache and is not part of the snapshot format.

Host-backed paths also resolve conventional, unambiguous DOS `~1` aliases for
mount ancestors and existing directory/file names. Brothers in Arms 3D builds
`\Progra~1\Brothe~1\sprites.bar` from its own module path. Expand aliases before
mount and overlay selection so CRT access, Win32 sharing and save writes refer
to the same files. Literal short filenames win. Colliding aliases remain
unresolved because CAB files do not retain the original short-name allocation
order. Ordinary paths retain the direct normalization path.

Flash Disk has a 32 MiB logical file-data quota, independent of physical RAM and
the object store. Serialize size-growth validation with writes/truncation; count
sparse logical lengths and refund through current file sizes after truncate/delete.
SD capacity is synthetic (minimum 64 MiB, rounded upward from content size).
Do not report the host disk's capacity as the emulated device's capacity.

Guest output buffers require `Cpu::check_guest_access` before consuming input or
mutating files. Loader `read_mem`/`write_mem` intentionally bypass guest protection
and are not permission probes. Stub and Unicorn check resident and cold image
permissions without committing cold pages merely to validate a pointer.

The original VFSTEST v1 fixture exercised 103 ARM checks, child sharing/duplication, protected outputs,
quota exhaustion/refund and cleanup. Native integration runs it twice and verifies
RAM restoration; the actual desktop runner also executes it. Keep the private
probe-directory refusal and never clean unknown game files. the historical RAMTEST v7's 132
checks remain regression coverage. No temporary production instrumentation.


## 23. DirectDraw DXPAK and compact Mobile interfaces

Do not identify a surface ABI solely by its CE Surface5 IID: both SDK families
use it. QueryInterface from a retained Surface4 starts an ambiguous view with
compact slots. Its first slot-19 Lock fixes the compact ABI; a writable 124-byte
DDSURFACEDESC2 passed to slot 25 fixes the retained Surface5 ABI (Lock 25,
Unlock 32, AlphaBlt 45). Views own their vtables and share pixel storage; selecting
one view must not rewrite another. Ordinary compact surfaces keep compact tables.

For 124-byte descriptors, DDSCAPS_PRIMARYSURFACE is 0x200 and OFFSCREENPLAIN
is 0x40. The compact 108-byte header uses 0x40 for its primary flag. Keep both
creation and returned descriptors consistent; otherwise a primary surface is
allocated off-screen and never published. A real HWND plus cooperative-level
flags at DirectDraw slot 20 is the older SetCooperativeLevel call, not a pair
of GetAvailableVidMem output pointers.

FIFA's observed failure was slot 25 dispatched as SetPalette, followed by 240
invalid memcpy scanlines and a NULL slot-32 call. Validate its actual ARM startup
and the compact/retained COM regression tests. Do not add title-name branches,
swallow the invalid memcpy, or retain temporary tracing in production.

Classic Compendium additionally leaves the Lock output uninitialized. On an
ambiguous retained view, NULL RECT/event plus WRITEONLY flags and a writable
124-byte output identify this Lock even without dwSize. After selecting the
retained ABI, always return DDSURFACEDESC2; random previous output contents must
not choose compact offsets. Tests cover first and subsequent dirty outputs and
the untouched byte after the 124-byte structure.

Retained slot 7 is BltFast, whereas compact slot 7 is Flip. A known source
surface in r3 plus bounded x/y and BltFast flags selects the retained view.
Implement the source rectangle to destination-coordinate copy and publish the
primary surface; drawing only into off-screen memory is not a successful boot.
The ARM game must visibly reach language selection and advance through input.


## 24. Key release ordering and repeat cadence

Polling key state must consider the newest pending event for the queried key
only (including the existing C1/D1 aliases). A pending release overrides an
older pressed state; unrelated releases never press other keys, and unrelated
presses never hide the queried key. Preserve held keys and diagonal input.

Keyboard repeat deadlines advance from now after each held-key round, rather
than catching up missed intervals like animation timers. A late host slice must
not deliver a burst of menu moves. Keep the 400 ms initial delay and the 33 ms
hold cadence. Do not change WM_TIMER/WM_PAINT scheduling for this fix.
Regressions cover release-before-message delivery, unrelated input, aliases,
held-key round-robin and delayed repeat without catch-up. No temporary tracing.


## 25. DirectDraw display timing and complete primary frames

WaitForVerticalBlank must not be a success-only stub. Model a 60 Hz display
clock using host monotonic time; BEGIN waits for the next blank edge and END
waits for its end. Preserve deadlines and arguments across thunk retries.
A waiting main thread yields to ready workers; a waiting worker parks with a
scheduler deadline and resumes the same call. Do not block the API gate for
an entire refresh interval. Do not advance missed presentation deadlines in
catch-up bursts after slow slices or parent resumption.

Pace full-primary write Lock/Unlock presentations, even when pixels are
unchanged, and synchronized Flip. Explicit vertical waits pay for the next
presentation once; avoid imposing a second wait. Partial/read-only locks and
off-screen sprite composition are not display presentations. Preserve
DDFLIP_NOVSYNC. The 60 Hz value is the modeled display policy, not a measured
Gizmondo panel specification.

While a primary surface is locked, memcpy scanlines and run-loop readback
must not publish partial images or inflate FPS. Publish the completed image
at Unlock, keep publication revisions distinct from completed-presentation telemetry, and preserve the
unlocked GAPI/direct-write path. COM views share the lock through their pixel
storage. Keep input ordering and repeat fixes: their regressions reproduce
independent defects. No title-name hacks or temporary production tracing.

Validate edge timing, static-image presentation pacing, retry argument
preservation, worker wakeup and locked-scanline suppression, plus actual ARM
FIFA/Classic startup and the existing ARM RAM/VFS integrations. The Windows
GUI tap/hold behavior and audio require the user's emulator test.


## 26. Frontend input polling is independent of pixel readback

FrameHook also drains frontend input and stop requests. Never gate all hook
calls on frame_counter changes or PRESENT_POLL_BACKOFF. A static DirectDraw
menu then holds an already released key for up to 250 ms, triggering Classic
Compendium's own frame-based repeat. FIFA's GetAsyncKeyState edge detection
can collapse a release/repress that arrives in that same delayed input batch.

Poll the frontend at FRONTEND_POLL_INTERVAL (4 ms), or immediately when a
frame or child launch requires it. Keep expensive pixel readback on its own
4 ms / 250 ms leased cadence and leave GUI snapshot throttling intact. Static
images must not bump frame_counter just to obtain input. Preserve ordered
keydown/keyup events, the existing key-state semantics and 60 Hz DirectDraw
presentation timing. Do not introduce a 30 FPS title override or button debounce
to hide this scheduling defect.

The static-image regression queues two press/release sequences under an
active direct-presentation lease. It must complete before the 250 ms readback
interval; it fails with the old hook gating. Actual ARM Classic with one 100 ms
Down press moves Chess to Checkers at 60 Hz after this fix. FIFA's interactive
rapid-tap result still requires the user's Windows GUI verification. No private
timing diagnostics or experimental cadence settings belong in delivery.



## Blocking message pumps and worker readiness

GetMessageW blocks the caller, not the whole process. Keep real event state,
original MSG pointer, filters, LR, worker eligibility and continuation identity.
Do not manufacture a message or FALSE return to yield. A main pump with parked
live workers uses the bounded wait_display_until continuation after due-message
processing and normal handoff. Existing single-thread behavior remains separate.
The original experiment and its limited headless measurements are retained in
[implementation notes](history/IMPLEMENTATION-NOTES.md#history-message-pump).

## PocketPC Preset ID


A PocketPC DEVICE_ID contains independent Preset and Platform byte arrays.
Some old registrations use Preset bytes, not the owner name or Platform ID.

Stop the game, open its settings, then use **Preset ID override (hexadecimal)**.
Enter opaque bytes as contiguous hexadecimal pairs. Empty keeps the previous
ASCII device name/default behavior. This override takes precedence over the
ASCII Device name for DEVICE_ID only; it does not rename the device registry.
The Platform ID and owner settings remain independent. Apply at next launch.

The override is process-local and never replaces the shared device identity.
It is ignored for Gizmondo. Restore the empty field to remove the override.
Existing settings and backups default to empty; Android preserves the new field
when saving other settings.

The IOCTL handler additionally accepts a 20-byte header-only size negotiation,
returns the required size in dwSize without touching the payload, and clears
its probe error on a successful device-ID response. This is a compatibility
extension for callers that do not use the documented zero-dwSize query.
No game executable or registration check is modified. These settings are not
an automatic unlock: use the registration code associated with your identity.

Validation: isolated original ARM routines for a supplied purchased game;
156 library tests, 591 API tests (4 GL tests ignored), and process-local identity
persistence regression. Full Android/desktop native builds and device gameplay
remain to be checked. No build dependencies or lockfile changes.


## Optional executable ARM diagnostics

The `arm-diagnostics` feature on pocket-core, pocket-desktop and
pocket-android-jni enables fixture-dependent HARDWARE DIAG integration tests.
It implies Unicorn but is not implied by Unicorn, default builds or CI.
Generate fixtures explicitly with `python3 tools/hardware-diag/build.py`, then
run the desired package with `cargo test -p <package> --features arm-diagnostics`.
CI retains unit tests, production CPU builds, native recording validation and
the downloadable HARDWARE DIAG ZIP. It does not execute diagnostic ARM suites,
run diagnostic Python ARM smoke tests, or ship fixtures between build jobs.
Synthetic unit tests of CPU/API contracts remain ordinary unit tests.

## Always-on execution optimizations

Host optimizations are always active on desktop, Steam Deck and Android. There
are no optimization switches in the settings, configuration model or execution
policies. Legacy `optimizations` JSON members are ignored and dropped on save.
These changes do not change the emulated CPU speed, FPS limit or FPS counter.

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
Host control settings are read, not changed. There is no cross-operation guard
cache, environment selector or experimental mode. MIPS translation is unchanged.
The forwarding pass has translation-only bookkeeping and keeps no state across
blocks, processes or snapshots. No snapshot-format change is introduced.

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

Native shared-texture caching, stable-channel framebuffer feedback batching and
NV sampler/uniform preparation are maintained in [GPU.md](GPU.md#nv-combiner-execution).
They apply automatically when their rendering path is used. Renderer choice and
the PocketPC NV extension compatibility gate remain separate supported settings;
these optimizations do not add game-specific overrides or change frame limits.

Native BeginPaint/EndPaint transactions honor a positive selected game frame
limit once after real visible drawing. Per-operation GDI writes stay unpaced;
an actual GX/EGL/DirectDraw presentation in that transaction suppresses another
wait. Host paint pacing anchors are transient and are cleared on both serialized
and direct in-memory snapshot restore. Keep window invalidation/guest callback
state separate from these host-only timing anchors.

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

`pocket-session::input::AccelerometerKeys` owns physical-sensor calibration,
filtering, rotation, digital hysteresis, source merging and relative aiming for
both GUI frontends. Configuration is per-game; no mapping is active by default.
The existing physical providers (SDL3 / Android SensorManager) remain the only
sample source. `KernelState::accelerometer_to_arrows` is host routing policy,
not archived guest state: it prevents simultaneous guest HTC/SEN sensor delivery.
Do not serialize host neutral positions or asserted motion commands. Stick output
uses `StylusAim`, not the grid router or visible-pointer state. See the
[frontend guide](FRONTENDS.md#physical-accelerometer-mapping) for user behavior.

### WinCE snapshot schema evolution

The process checkpoint uses WinCE container 12 with stable independently
versioned records; its schema is declared alongside KernelSnapshot. Never
renumber/reuse an ID or silently default missing guest resources. Host-only
cache fixes should not alter payloads. Change a record version and add a local
conversion when its nested bincode representation changes; optional extensions
need explicit safe defaults. Preserve the synthetic reference fixture and
compatibility tests. See [the format contract](SNAPSHOT-WINCE-FORMAT.md).

### DLL thread notification opt-outs

[`DisableThreadLibraryCalls`](https://learn.microsoft.com/en-us/previous-versions/ms939452(v=msdn.10))
is stateful. Native DLL handles are recorded in
`KernelState::disabled_dll_thread_notifications`; only thread attach/detach
notifications are suppressed, including callbacks still queued behind another
DLL. Process detach and ordinary unload retain their callback and resource
teardown paths. Unload removes the module's opt-out. HLE DLL handles have no guest
entry point; invalid handles fail with `ERROR_INVALID_HANDLE`. The policy is
shared by Desktop/Android and saved in optional WinCE record `0x0717`.

This is required by NFS Shift's Maestro plug-in: its DllMain requests the opt-out
on process attach and frees shared synthesis lookup tables on other reasons.
Reporting success without applying the opt-out frees live audio tables during
worker-thread creation/exit and corrupts resampling lengths and playback steps.

### Native COM and synchronous window sends

[The lifecycle contract](WINCE-LIFECYCLE.md) is the implementation reference for
native class factories, real IUnknown reference cleanup, HGLOBAL streams,
binding contexts, owner-thread sends and combined message/object waits. Reuse
the shared guest callback frames and loader/VFS services. COM metadata holds
resource leases only; send metadata refers to existing NotifyMessageFrame and
guest-clock wait deadlines. Their independent snapshot records are `0x0308`–
`0x030a` and `0x0602`. Never replace callback/loader errors with successful null
results or add a second continuation/clock registry. Active DLL callbacks and
COM-owned servers pin their images until their owning lifetime ends.

CE image/resource loading, typed CEDB, MIKE hives, Automation metadata, console
and standard applet ownership are specified in
[Metadata and stores](WINCE-METADATA-AND-STORES.md). Keep those services in the
shared backend and their extension records separate from existing game state.

[CE device services](WINCE-SERVICES.md) defines shared provider registrations,
notification delivery, virtual RTC, suspension and SIP ownership. Device ABI
selection is explicit; a PE minimum subsystem version does not prove its OS ABI.
Forced thread teardown uses the existing callback heap/export roots, with no
second continuation stack.
