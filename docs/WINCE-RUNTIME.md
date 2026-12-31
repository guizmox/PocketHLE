# WinCE image runtime

Windows CE images use the shared PE loader, CPU, WinCE dispatcher and session
manager. Start with [image setup](WINDOWS-CE.md) or
[architecture and contributor contracts](AGENTS.md). USER controls have a
[separate reference](WINCE-CONTROLS.md). Snapshot record IDs and versions are
defined in the [record registry](SNAPSHOT-WINCE-FORMAT.md).

## Version policy

[Runtime checks](../crates/pocket-kernel/src/ce_runtime.rs) keep three inputs separate.

| Input | Controls |
|---|---|
| Reported OS | Image version first, then the [Pocket PC setting](OPTIONS.md), otherwise 5.2. Used by version queries, Control Panel, invalid GetMessage filters and automatic context menus. |
| Imported image | ROM setup, shell and taskbar, native calls, process and memory rules, registry, locales, OLE and ActiveSync. Selecting the same number for a standalone app never enables image services. |
| Executable target | GetProcessVersion and DPI virtualization with HI_RES_AWARE. Catalogue labels and Automatic share the [supported targets](../crates/pocket-library/src/windows_ce.rs). A recognized CAB minimum can raise the estimate without changing the PE metadata. |

[API-set ABI](../crates/pocket-kernel/src/ce_services.rs) validates image profiles
at load and snapshot restore. A version mentioned in an API implementation
does not by itself restrict export availability.

## Image loading, DLLs and processes

- [Image adapter](../crates/pocket-core/src/ce_image.rs) validates the extracted
  tree and reads system exports, fonts, hives and fixed ROM data addresses.
- Shell folder queries prefer `HKLM\System\Explorer\Shell Folders`. Images
  also consult `HKLM\Explorer\Shell Folders` when a value is missing or empty.
- At device startup, [application defaults](../crates/pocket-core/src/ce_image_defaults.rs)
  fill missing private registry values once per group. Existing values, including
  empty ones, win. During built-in application setup, the presence of
  `iexplore.exe`, `asform.dll` and `webview.dll` enables classic Pocket IE
  COM and HTML defaults on any image. Only the fallback start page requires
  `blank.htm`. Once initialized, profile changes and upgrades preserve deletions.
- Optional TypeLib discovery scans up to 4,096 sorted EXE/DLL/OCX/CPL files
  (64 MiB each, 256 MiB total) once. Unreadable or oversized candidates are
  skipped with warnings. Invalid or oversized fonts are skipped independently
  (128 files, 8 MiB each, 32 MiB of outlines). Path isolation and mandatory
  system metadata checks still apply.
- [PE loader](../crates/pocket-pe/src/lib.rs) uses validated packed CE
  `.pdata` to recover ARM execution metadata for certain reconstructed ROM
  modules with an incorrect MIPS COFF tag. It preserves ARM/Thumb entry state
  and leaves the installed image bytes intact. Export-name discovery accepts
  metadata-only addresses under the PE validator's rules. Executable imports
  require valid mapped targets.
- For ARM builds of SDL 1.2.13, the loader can bind a missing `WIN_Activate`
  to the [empty GAPI callback used by SDL 1.2.15](https://sources.debian.org/src/libsdl1.2/1.2.15%2Bdfsg2-6/src/video/gapi/SDL_gapivideo.c/#L2525).
  It changes one data pointer in memory only when the SDL exports, window
  procedure and both video drivers identify the same missing binding.
- CE image DLL lookup uses exact guest paths through the mounted VFS.
  A bare name searches the application directory, Windows and the device
  root. Dependencies also search next to their importer in the guest
  namespace. The writable overlay and whiteouts apply to native modules
  and their MUI resources. An explicit path stays scoped to that location.
  An application launched from a mounted device directory searches that
  directory and then the mounted Windows directory. Standalone games
  outside a mounted device directory use their compatibility search roots.
- `LoadDriver` and CE no-paging loads use the native loader's eager path. A
  datafile maps only resource sections, without imports, executable exports or
  DllMain.
- Fixed-address ROM DLLs constrain initial private slot bounds. CER1 metadata
  places split writable sections at their recorded RAM addresses and translates
  IAT and data exports in memory. Sections already assigned to the private slot
  by a CER1 module also constrain the heap and thread stacks before the DLL is
  loaded. Runtime mapping validates and charges each range.

### Concurrent child startup

Each child has its own CPU, heaps and GUI. Processes share the device VFS,
registry and services. `LaunchQueue` holds one pending request and a separate
suspended child. A busy slot fails with `ERROR_BUSY` before handle allocation.
A restored child takes priority over a pending request.

The [launch handler](../crates/pocket-winceapi/src/coredll/child_launch.rs)
keeps the loaded child behind a gate while publishing the result.

1. `CreateProcessW` separates the executable from the WinMain arguments.
   On re-entry it rechecks the stack and writes all four fields if the
   caller supplied `PROCESS_INFORMATION`. `ShellExecuteEx` retains a process
   handle only for `SEE_MASK_NOCLOSEPROCESS`.
2. The caller closes unused handles before release. Missing child mappings
   yield `ERROR_INVALID_HANDLE`. Failed publication requests termination of
   a still-held child. Image allocation errors follow the kernel error path.
3. Opening the gate preserves the primary thread's `CREATE_SUSPENDED` count.
   Otherwise either process can run next. The host loading timeout imposes
   no guest scheduling order.

Waits and exit-code queries share exit state. Primary thread exit can be
visible before process completion, which follows host teardown.

### Foreground ownership across processes

Loading a concurrent child leaves the parent in front. A visible window
intersecting the screen, completed presentation or direct framebuffer
transfer gives the child one chance to claim the display from that parent.
A sibling already in front keeps it. Explicit activation observed by the
child consumes the opportunity. Backlight changes and host refreshes alone
do not qualify. Inline launches transfer control while the parent is suspended.

Desktop and Android clear held input on observed focus loss. See the
[child lifecycle tests](../crates/pocket-session/src/launch/child_tests.rs)
and [checkpoint format](SNAPSHOT-WINCE-FORMAT.md#pending-foreground-transfer).

### Image and thread lifetimes

The ARM EXE loader reserves pages and completes aliases and IAT fixups before
discarding section payloads in `Process.image`. Section metadata remains there,
resources move to `KernelState.resources` and the CPU retains only cold backing.
MIPS and CPU wrappers without deferred-page support keep eager loading. See
[demand commitment](AGENTS.md#19-demand-commitment-of-arm-image-pages).

`LoadedModule.resident_regions` records exact section and thunk mappings.
Unload and rollback remove hooks, translated code, permission history and
dispatcher cache entries before a slot is reused. Resource satellites follow
their owner's reference unless retained separately. HLE system modules are
pinned for the process lifetime.

Guest return, `ExitThread` and `TerminateThread` free stacks while handles and
exit codes remain available to waits, duplicates and `GetExitCodeThread`.
Private stacks return to the mapped heap arena and refund resident charges;
external and main stacks unmap at their thread's exit, even with live workers.
Failed creation rolls back the reservation. Preserve guard pages and return
from `CreateThread` to the creator.

### Native dependencies

Runtime loads use an opaque module checkpoint. Check the planned base and
handle before installing guest memory. Publish the mapping and commit its slot
together. On failure, roll the graph back through the kernel in reverse order.
The test-support fixture path is reserved for pre-existing system modules.

Use `KernelState::loaded_modules()` for inspection. Publish, reorder, attach
and release modules through the kernel registry. Use the mapped base for
dependency edges and attach callbacks, and the public handle for retention.
A partial ordering must preserve every resident mapping. Slot allocation
commits only after a successful mapping. On rollback, restore both the
free slots and the high-water mark.

`LoadLibrary` maps and binds the graph before calling PROCESS_ATTACH. Resolve
dependencies beside the importer first, case-insensitively, then use the
existing search order. Publish exports before traversal to bind cycles once.
HLE imports retain their hooks; native imports bind relocated names or ordinals,
including supported forwarders. The resolver rejects repeated forwarder targets
and bounds each chain. ARM EXE imports into native DLL data bind and attach before
entry; function-only imports retain lazy dispatch.

For `ws2.dll` and `btd.dll`, a nonempty named export table that differs from
the bundled SDK table replaces it as a whole. Missing, unreadable or empty
tables leave the defaults in place. Never fill gaps from another SDK.
With a WS2 override, the virtual module publishes only registered socket APIs
and their image aliases. Static imports cannot add unsupported exports.
Bluetooth driver code still binds natively, independently of `btdrt.dll`
discovery hooks. Export metadata alone adds no Bluetooth functionality.

`LoadedModule.dependencies` stores native edges. The refcount counts explicit
loads, so an import-only module starts at zero and a later explicit load adds
one. FreeLibrary collects modules unreachable from explicit or main-image roots,
including cycles. Attach walks dependencies first and detach reverses the order.
Keep the whole retiring group mapped until its callbacks end. A failed attach
detaches only completed new attaches in reverse order. Roll back new images,
exports, hooks, RAM charges and slots while retaining resident dependencies.
Missing dependency returns 126, missing export 127 and rejected attach 1114.
Unresolved native imports must fail.

### DLL lifecycle notifications

`dll_lifecycle` preserves registers, SP, FPSCR and the caller's LastError using
the dedicated return hook at `0xF0000008`. Worker attach runs before first entry,
in load order, with no retroactive callback when a DLL loads on an existing
thread. Clean thread detach runs in reverse order on the exiting stack. Skip
passive satellites and partially initialized modules. Ignore thread notification
and process-detach return values.

Explicit FreeLibrary passes NULL as the PROCESS_DETACH reserved argument.
ExitProcess and top-level EXE return pass a non-null argument and keep all
mappings and the calling stack until detach completes, regardless of load
references. Main ExitThread with workers remaining sends THREAD_DETACH; the last
worker performs process detach on its own stack. Normal process exit skips
thread notifications for other live threads.

Forced thread/process termination and the CE implicit termination trap skip
guest DLL callbacks. Host Stop and slice exhaustion use their existing teardown paths. Callback sequences
exclude other workers and API-boundary preemption; yielded callbacks keep their
own frames. Cross-thread synchronization and recursive load/unload inside DllMain
remain outside the supported entry-point contract.

`DisableThreadLibraryCalls` records native handles in
`KernelState::disabled_dll_thread_notifications` and suppresses queued and future
thread attach/detach callbacks. Unload clears the opt-out. Process detach and
ordinary unload still run; HLE handles have no guest entry and invalid handles
return `ERROR_INVALID_HANDLE`. Both frontends save the policy in record
`0x0717`. NFS Shift's Maestro plug-in relies on it to keep synthesis tables live
during worker creation and exit.
[WinCE API reference](https://learn.microsoft.com/en-us/previous-versions/windows/embedded/ms939452(v=msdn.10)) ·
[DLL validation](history/VALIDATION.md#dll-thread-notification-diagnostic)

The ARM fixtures verify ordering, thread identity, reserved arguments, errors
and failure rollback. All three exit variants check RAMTEST.TXT, DLLTEST.TXT
and the full dependency sequence in DEPTEST.TXT, including direct/ordinal
imports, shared and explicit references, rejected attach and cycles.

## Guest memory, exceptions and callbacks

A synchronous window creation stores its thread, guest SP, HWND and stage
in `WindowCreation`. Select the current thread before interpreting a return.
Both normal completion and non-local unwind call `leave`, which frees the
current CREATESTRUCT and restores its parent. A thread switch must keep the
buffer alive. The same guest SP can occur on different threads.

The dispatcher runs the call filter before choosing a route. Keep handler
precedence and error propagation in [dispatch_policy.rs](../crates/pocket-winceapi/src/dispatch_policy.rs).
A console input yield returns before the handler runs. A handler failure may
instead need to reach the guest exception bridge or the session diagnostic.
Check both paths when adding a fallback.

Choose the continuation by the registers the interrupted API still owns.

| GuestCallFrame method | Registers restored in order | Use when |
| --- | --- | --- |
| `restore` | R0–R3, SP, LR | The saved stack belongs to the interrupted API. |
| `restore_on_current_stack` | R0–R3, LR | The continuation owns SP or needs to restore it after LR. |
| `restore_preserving_r0` | SP, R1–R3, LR | The interrupted API consumes the callback result in R0. |

A full message dispatch also owns nonvolatile registers. Use
`DispatchMessageFrame` there. Exercise nested callbacks with distinct stack
pointers and return addresses in `callback_contract_tests`.

`Cpu::check_guest_access` checks guest permissions and can inspect a cold
image page without committing it. Loader/debugger `read_mem` and
`write_mem` are privileged transfers. Use the checked guest-memory helpers
at API boundaries. Keep invalid guest buffers, normal API allocation
failure and typed image-page OOM distinct. Validate the entire output
before a side effect and revalidate it after a guest callback.

Virtual RAM reservations, committed pages, permissions and resident costs
have distinct owners. Reallocations preserve the old allocation on failure.
Guest allocator APIs reject system-owned blocks. UI, COM, service and DLL
callbacks use the shared continuation machinery and subsystem-owned scratch
allocations. Normal return publishes validated outputs. Supported nonlocal
returns retire abandoned frame storage. Forced thread retirement frees its
HLE state without entering the abandoned guest stack. The [RAM
contracts](AGENTS.md#16-guest-ram-diagnostic-and-failure-contracts) document
API errors and the real ARM diagnostic.

For a non-null block and nonzero request, `HeapReAlloc` with
`HEAP_REALLOC_IN_PLACE_ONLY` (0x10) can consume the adjacent free extent or
return unused space. If the block cannot grow there, the old address, data and
size remain valid. The process and private heaps share this path, including
rollback of page charges. Only the newly exposed tail is zeroed in place.
The CRT, null pointer and process-heap zero-size paths retain their existing
semantics. No new fields are serialized.

The legacy ARM and Thumb loader records the mapped `.pdata` range for
each executable image. Exception dispatch walks the faulting thread's
stack, using those records and the executed prologue or remaining
epilogue to recover the caller. A separate unwind pass calls termination
handlers and restores the selected frame before resuming execution.
Guest exceptions flagged noncontinuable cannot resume from a filter.

`__C_specific_handler` uses CE scope tables for `__except` and
`__finally`. Native MSVC `__CxxFrameHandler` and `__CxxFrameHandler3`
use legacy exception maps for typed catches, catch-all, and destructor
funclets. The registered Win32-style process exception filter remains the
fallback after the frame search. The [MFC bridge](MFC.md) owns its separate
HLE exception model.

The walker handles recognized integer ARM/Thumb frame instructions.
Unknown unwind metadata or instruction sequences stop the walk. Nested
or collided unwinds, C++ rethrow, and the ARMNT unwind format are outside
this implementation. An unhandled CPU fault retains its address and
register diagnostic. Keep normal teardown, forced termination and
nonlocal return distinct when changing an owner.

### COREDLL C++ imports and RTTI

A CE image's ordinal table takes precedence over the [bundled names](../crates/pocket-winceapi/data/coredll-ordinals.json),
including missing entries. [Dispatch](../crates/pocket-winceapi/src/dispatch_policy.rs)
uses a handler or an allowed native implementation, then the unimplemented-call
policy. The private `type_info` copies (1568–1569) lack HLE handlers.

The [C++ runtime](../crates/pocket-winceapi/src/cpp_runtime.rs) binds static
main-image imports for the `std::exception` and `type_info` vtables (1579–1580)
as data. Binding requires the runtime service and excludes dynamic
`GetProcAddress` lookup. Assignment copies owned messages before releasing
old storage and preserves borrowed messages. Complex type names retain
their decorated spelling.

[RTTI](../crates/pocket-winceapi/src/cpp_runtime/rtti.rs) reads legacy 32-bit
MSVC absolute descriptors. The source subobject, signed vfptr delta and
preorder base ranges identify a unique accessible target. Paths to one
virtual subobject can share an address. The walker accepts 4,096 descriptors.
Names and messages require a NUL within 4,096 bytes.

| Condition | Result |
| --- | --- |
| Ordinary cast failure | Null for a pointer, `std::bad_cast` for a reference |
| Null operand to `typeid` | `std::bad_typeid` |
| Unreadable displacements, malformed ranges or allocation failure | Session diagnostic |

The [guest metadata](../crates/pocket-winceapi/src/cpp_runtime/metadata.rs)
shares descriptors between catch matching and RTTI. Each vtable points back
to its complete-object locator. Both generated types derive publicly from
`std::exception` at offset zero. A reference preserves the thrown type. A
value copy takes the catch type, so catching by value as `std::exception`
slices the object.

The ARM handler runs the private destructor after the catch to free each
generated object and its message. `uncaught_exception` covers cleanup and
catch-copy callbacks on the current thread, excluding the catch body and
final destruction. MIPS unwinding is unsupported. SEH tracing skips
unavailable registers without interrupting dispatch.

Snapshots retain the guest heap, export roots and callback phases. Older
objects keep their original vtables. New throws use a separate metadata
block when restoring an older session. Legacy callback phases lack the
propagation marker.

## VFS and stores

For CE 3–6 images, `IsValidLocale` checks the guest `\Windows\wince.nls`
index for both installed and supported locales. The reader accepts the
five-DWORD header with fields 1 and 3 after the count and validates all
LCID offsets. CE 2.11, standalone applications and missing or invalid
indexes use en-US only. This check does not change the default language
or provide localized formatting.

The installed tree and writable overlay share a normalized guest
namespace. Respect whiteouts, read-only overlays and the most specific
canonical mount boundary, including symlinks. `vfs_contract.rs` owns sharing,
creation, errors and quotas. Keep `VfsShared` in the process launch context:
handle aliases share open-description leases and attributes until the last
alias or export closes. Check sharing in both directions before truncating or
creating. Extra attributes are session state.

Missing parent directories fail creation, directory removal rejects nonempty
directories and rename preserves existing destinations. CRT append seeks to EOF
on every write. Enumeration reuses sibling lookups, returns the same
attributes as attribute queries and advances after successful output.

Exact paths win across eligible mounts. The read-only basename index limits
recursive fallback to the ASCII-folded basename bucket while preserving suffix
ranking, traversal order, isolation and ambiguity checks. Exact and writable
lookups see the live filesystem; the index is transient and excluded from
snapshots. Toy Golf depends on inexpensive probes for loose assets before CFL
archive access.

Expand conventional DOS `~1` aliases before choosing mounts and overlays so
Win32, CRT and save writes agree. Literal names win and colliding aliases stay
unresolved. Brothers in Arms 3D uses `\Progra~1\Brothe~1\sprites.bar`; CAB files
do not preserve allocation order for ambiguous short names.

Flash Disk has 32 MiB logical file data, separate from RAM and the object store.
Serialize size-growth validation with writes and truncation, count sparse
lengths and refund by current size. SD reports synthetic capacity rounded up
from content size, with a 64 MiB minimum. Check guest outputs before consuming
input or mutating files using the [guest memory contract](#guest-memory-exceptions-and-callbacks).

The original VFSTEST v1 covered 103 checks; RAMTEST v7 covered 132. Native ARM
runs VFSTEST twice and verifies RAM restoration; the desktop runner also
executes it. Preserve its private probe-directory refusal and clean only probe files.

Prefer bounded VFS reads and staged sibling-file publication for internal
stores. Keep parsing, preparation and durable commit separate. Retain the
previous file and registry state until publication succeeds.

| Store | Scope |
| --- | --- |
| Registry | MIKE/EKIM hives seed one private device. With no hives, the supported flat `default.fdf` format can seed it instead. The hive parser bounds cells, strings and recursion and preserves unsupported types as raw data. RegSetValueExW preserves complete values within its 1 MiB limit. MUI string queries resolve resource locators through the VFS. |
| CEDB | Contacts keep their existing owner. Legacy and extended calls share the typed system volume. Legacy database handles can subscribe a window to record changes committed by other handles on the same device. Closing a handle or destroying its window releases the subscription. Snapshots retain subscriptions and pending notifications. Native CEDB/EDB files and ROM database initialization files require separate parsers. |
| Console | CON: owns bounded input/edit/history state. NUL: supplies EOF/discard. The original guest interpreter parses commands. Pending input parks the caller and console aliases retain their shared VFS description. |
| Standard control panel | Passive cplmain resources and shared controls implement Owner, Display, Keyboard, Mouse, System, sound and Input Panel pages. Validate the full form before durable registry publication. |

## COM, Automation and local documents

The OLE32 HLE entry point `CoGetMalloc` clears a writable output and returns
`E_NOTIMPL` for the task context (1). Invalid contexts return `E_INVALIDARG`,
and invalid outputs return `E_POINTER`. A guest IMalloc vtable is unavailable.
The separate CoTaskMem allocation functions remain callable.

HLE media and XML providers keep their existing classes. Other native
in-process COM classes resolve private `HKCR\CLSID\{guid}\InprocServer32`
and call the original `DllGetClassObject`. A successfully resolved server
has a process-lifetime pin. COM tracks per-thread initialization and
apartment choice. Proxies, cross-apartment marshalling and native
out-of-process activation are outside this broker's API surface.

The Windows Media Player compatibility object accepts IUnknown, IDispatch
and its existing player IID. Each new player or child owns a single guest
allocation containing its 64-slot table and reference count. A successful
QueryInterface retains the object. Final Release frees the allocation.
Older snapshots with separate player and table allocations retain their
original borrowed lifetime. Collection methods remain compatibility stubs.
Boolean getters write a two-byte VARIANT_BOOL.

New players read local clips through the guest VFS (up to 511 UTF-16
code units and 8 MiB of input). The file contents select the decoder, so
temporary files do not need a matching extension. Supported mono and stereo
sources are MP3, RIFF/WAVE PCM (8 or 16 bits), Microsoft ADPCM, single-stream
Ogg Vorbis, and WMA v1/v2 in single-audio-stream ASF with fixed-size packets
and complete, non-interleaved media objects. WMA Pro, DRM, fragmented objects,
Ogg Opus and IMA ADPCM are outside this subset. The mixer receives signed
16-bit PCM. Failed loads leave the previous voice intact.

Controls and settings retain the
player. Each player owns one independent mixer group. Setting the URL decodes
the clip synchronously before replacing that group. Disabling autoStart
preloads a paused voice. Play, pause, stop/rewind, position, loop mode and
volume use the shared Desktop and Android mixer. Close and final release
discard the voice. Replaying a finished one-shot reopens its guest path.

The decoder accepts up to 8,388,608 interleaved samples per clip and checks
a combined 16,777,216-sample voice budget when admitting a clip. Network URLs,
video and general WMP automation are unsupported. Player state lives in the
guest allocation and the existing audio snapshot stores PCM and position.
Legacy objects keep their original behavior until recreated. A fresh game
launch is recommended when testing audio after upgrading.

Reference scopes carry actual IUnknown references. Reentrancy checks and
reference removal before Release prevent double retirement. Bind contexts
retain bound and named objects. HGLOBAL stream clones share backing bytes
with separate cursors. Owned BSTR/SAFEARRAY storage, typed library metadata
and IErrorInfo thread references have bounded shared owners. Native
Automation invocation validates descriptors and arguments before calling
the guest and transfers results only after output validation. Unsupported
conventions, descriptor operations and nested owned types return explicit
errors.

The fallback document site delegates parsing and drawing to the original
MSHTML and URLMON. Private defaults fill missing associations, types and
browser-zone settings once when the matching DLLs are supplied. This includes
the native MultiLanguage class from `mlang.dll` for HTML form encoding.
Registered native servers and existing settings take precedence. Document navigation
keeps the target moniker and in-document location separate. Completion
invalidates the shell view through USER, including when its first paint
preceded parsing. Close deactivates the view and site before releasing their
references. WinINet preserves query parameters when URLMon requests only the
URL path. HTTP and HTTPS use the host provider described in
[connectivity](WINDOWS-CE.md#desktop-applications-and-connectivity).

## Shell, windows and waits

Some ARM applications register a callback adapter on the active stack
using `DWL_DLGPROC` or `GWL_WNDPROC`. On an execute fault, PocketHLE-Reborn can
interpret the two literal loads that supply the object pointer and branch
to an executable procedure. It checks the current HWND, stack bounds,
instruction sequence and target permissions on every use. Stack pages
remain non-executable.

A window class explicitly registered with an empty UTF-16 string can be
created by that name or its atom. An unreadable pointer cannot select it.
Unknown class names still fail with `ERROR_CANNOT_FIND_WND_CLASS` (1407),
including optional tooltip classes requested by MSHTML.

A shell may register its desktop HWND or create an ordinary desktop window.
Shell execution resolves image shortcuts, icons and file associations through
the device VFS/registry.
Folder requests can use the same-process SHEL API set. Slot 9 uses the
provider's registered signature width to select its argument layout.
Fallback folder launch uses the image's Explorer executable.

The registered taskbar receives the native GWES window lifecycle and
activation notifications for the selected CE version. External windows
have device-unique handles with copied titles, styles and class icons.
An activation is applied by the process that owns the window. Taskbar
identities, queued notifications and pending activation survive a
checkpoint. The desktop rebuilds the cross-process view after restore.

SaveDC retains selected objects until the saved state is consumed or
the DC is destroyed. DeleteDC cannot destroy a bitmap or a DC borrowed
from DirectDraw. DeleteObject cannot destroy a DC. GetObjectW reports
the effective solid or null brush and pen as a 12-byte LOGBRUSH or
16-byte LOGPEN. The pen model does not retain dash styles.

Classic CE pumps actual paint invalidations and posted messages. USER
retires windows, DCs, menus, clipboard/drag ownership and scratch frames
on window destruction or owning thread exit. Focus belongs to the calling
GUI thread. Modal dialogs and tracked menus reserve input until they
return. List-view double taps use the shared device timeout. The
[controls guide](WINCE-CONTROLS.md) covers the USER/GDI contracts.

Cross-thread window sends and destruction use the owner's queue and
checkpointable wait deadlines. A timed-out or abandoned sender cannot
publish into an obsolete result buffer. Recipient disappearance wakes
the sender with failure. Combined message/object waits use the shared
readiness predicate. Ordinary object waits leave pending sends in the
GUI queue.

### Active window and keyboard focus

Use `KernelState::active_window()` to read the stored HWND, including zero.
The WinCE helper in `coredll/window_lifecycle.rs` applies a separate guest
policy. With no stored HWND it returns the main window unless Pocket PC is
minimized. A focused edit control may belong to a different HWND. Reading
the active window must never move focus, raise a panel or post a message.

The field is private to the kernel. Use the same transitions in tests and
production. None of these operations dispatches callbacks or raises panels.
WinCE owns message order, guest validation and repainting.

| KernelState operation | Caller and effect |
|---|---|
| `activate_preserving_focus` | Creation, show, taskbar and dialog entry select a nonzero HWND. A file dialog then focuses its list. |
| `deactivate_preserving_focus` | Explicit null activation leaves the focused control alone. |
| `activate_and_focus_window` | Classic activation and console creation give the window keyboard focus too. |
| `restore_dialog_owner` | Modal return, file dialog and control panel cleanup restore the saved pair verbatim, even after owner cleanup. |
| `deactivate_for_minimize` | Reset input and clear activation and focus. WinCE posts WM_ACTIVATE and WM_KILLFOCUS using the old focus before setting WS_MINIMIZE. |

Rust child modules can still access private fields. Keep direct writes in
the transitions above, the replacement-window selection in
`window_cleanup.rs`, initialization in `initial_state.rs` and silent snapshot
installation in `kernel_snapshot_install.rs`. Capture in `kernel_snapshot.rs`
keeps record `0x081d`, version 1, one raw `u32` independent of focus.

#### Showing a secondary window

When `ShowWindow` changes the active window, the [activation handler](../crates/pocket-winceapi/src/coredll/window_activation.rs)
sends `WM_ACTIVATE` to the previous window if it still exists on the calling
thread (`WA_INACTIVE`), then to the eligible secondary top-level window
(`WA_ACTIVE`). Each receives the other HWND in `lParam`. Cross-queue
asynchronous activation is unsupported.

After each callback the target must remain active, visible, enabled and
owned by the caller. Focus already inside the target is preserved. Otherwise
`SetFocus` runs before return. Showing an already active window preserves
cleared focus. Main-window startup and dialogs have separate sequences.
Invalid callback phases or missing services release the shared callback
frame and report a dispatch failure.

For native windows, `MoveWindow` with unchanged bounds preserves pending
invalidations without requesting another repaint.

## Bitmap transfers and compatibility responses

`SetDIBits` and `GetDIBits` transfer partial or full scan lines between an
unselected compatible RGB565 bitmap and a 40-byte BITMAPINFOHEADER with
matching dimensions. They support DIB_RGB_COLORS, BI_RGB (16-bit RGB555,
24-bit BGR, 32-bit BGRX) and 16-bit BI_BITFIELDS with RGB555 or RGB565 masks.
Rows use DWORD alignment and follow the sign of the header height. A null
GetDIBits buffer and zero bit depth request the image layout. Indexed bitmaps,
compressed formats, guest-backed sections and selected bitmaps are rejected.
SetDIBitsToDevice and StretchDIBits use the separate drawing path.

The following table covers all explicit constant registrations in
`coredll/exports.rs` and `coredll/wave_out.rs`. A return value alone cannot
establish support. Trace the importing game and test the listed effect before
replacing a compatibility response. Higher priority goes to callers that rely
on output memory or state after an apparent success.

| COREDLL API | Response | Interpretation and next functional check |
| --- | --- | --- |
| `GetIdleTime` | `u32::MAX` | Unsupported counter sentinel. Check the caller's fallback. |
| `GetFileInformationByHandle` | `0` | Explicit failure. Check metadata and last error before implementing. |
| `ImmDisableIME` | `1` | Simulated success. Verify composition after thread changes. |
| `ClipCursor` | `1` | Simulated success. Trace cursor clipping at window edges. |
| `GetSystemPaletteEntries` | `0` | No entries. Check indexed display fallbacks. |
| `waveOutMessage` | `0` | Possible false success. Identify the message and any required output first. |
| `UnregisterFunc1` | `0` | Unclassified legacy result. Identify the caller and ownership contract. |
| `GdiSetBatchLimit` | `1` | Immediate renderer. No queue limit is stored. |
| `GdiFlush` | `1` | Synchronous no-op. Check visibility of writes before presentation. |
| `SystemIdleTimerReset` | `0` | No idle timer. Preserve the fast path used by Toy Golf. |
| `ImmEscapeW` | `0` | Unsupported escape. Check individual command contracts. |
| `ImmSetCompositionWindow` | `1` | Simulated success. Check composition positioning. |
| `CacheSync` | `1` | Compatibility hint. Test code modification and translation invalidation. |

The SIP handlers validate the keyboard identifier and return status 1.
`SetROP2` and `SetStretchBltMode` (bundled ordinal 1825 for the latter)
track valid selections per DC and return the previous mode. SaveDC and RestoreDC include those selections. Disk snapshots
retain the previous schema and restore default modes. The rasterizer does
not yet implement every selected operation or filter.

DirectDraw palettes store entries in the guest heap. The clipper remembers
its HWND. List operations and device identification return E_NOTIMPL.
Enumeration callbacks and indexed rendering still need independent validation.

FMOD CE fallback accepts fmodce.dll and numeric versions. Explicit handlers
and supplied native middleware take precedence. Without a DLL, GetVersion
reports 3.75, FSOUND_Init returns 1 and unknown symbols return zero. Neither
this nor the nSoundX fallback produces audio. HSS group controls apply to
active channels belonging to the addressed speaker. WMP get_URL returns an
owned BSTR for the last accepted local path. Free it with SysFreeString.
Collection slots remain compatibility responses.

CLI runs default to unlimited messages. Pass an explicit budget for bounded
diagnostics. CAB imports prefer declared paths and unambiguous installer
metadata. Choose geometry and rotation manually for handset-specific builds.

## Device services

One shared service context belongs to a device. API-set registrations
carry owned handles and bounded method/signature tables. CE 2.11, 3, 4 and 5 use
32-bit signatures and CE 6 uses 64-bit signatures. Registration validates
the owner, IDs and executable guest addresses. Provider references pin
the owning code, and owner exit withdraws the registrations. Ordinary
registration supports same-process dispatch. On CE 2.11 and 3, the implicit
`SHEL` call that opens an Explorer window also crosses processes. It copies
the caller's UTF-16 path and flags, invokes the registered method on the
provider's message pump, and returns the guest result. A checkpoint can be
captured after the call completes. Other PSL methods require their own
marshalling contracts. [Native AFD and NE2000 test paths](../repro/ce-network/REPRODUCTION.md)

Local ActSync targets a single guest window with a nonzero procedure in the
owning process. Connection and dialog notifications use the `ReplLog` class.
The CE 6 peer descriptor goes to `RapiSrv` once its window is ready.
Missing or ambiguous recipients never redirect messages to other windows.

Device notifications reuse process launch and named events. The virtual
RTC changes a shared UTC offset. Local time and time-zone queries use the
virtual UTC zone. Scheduler deadlines use the monotonic guest clock.
`SetSystemPowerState` accepts **On**, **Off** and **Suspend** by name or by
their WinCE flags. A supplied name takes precedence over the numeric flags.
Additional registry state names can map to these same transitions. **Off**
ends the emulation session, including its guest child processes, and runs the
frontend's normal cleanup. **Suspend** uses the same sleep and wake path as
`PowerOffSystem`. The frontend continues polling input and checkpoints, and
new guest input wakes the device. WinCE resumes the call and delivers a resume
notification to subscribed queues. Boot, reset, critical and idle states
return an unsupported-state error.
SIP enumeration and geometry use the shared keyboard and guest callback
frames. Debug zones remain process-local. AFS name reservation and
ActivateDeviceEx validation do not mount a native filesystem or activate
arbitrary drivers. Provider-dependent APIs return explicit unavailable
results where their backing service is missing.

### CE point-to-point message queues

Each process owns [reader or writer handles](../crates/pocket-kernel/src/message_queue.rs).
`CreateMsgQueue` joins a live device queue by name, retains its original
limits and reports `ERROR_ALREADY_EXISTS`. `OpenMsgQueue` selects a live
source by PID and handle, then uses the requested direction. Closing a
handle or exiting its process leaves other endpoints intact.

Alerts precede regular messages, FIFO within each group. A short buffer or
failed copy leaves the message pending. Readers can await service notifications
before the first writer. After the last writer leaves they drain the queue,
then receive `ERROR_PIPE_NOT_CONNECTED` unless `MSGQUEUE_ALLOW_BROKEN` allows
absent peers. Zero timeout polls, finite waits retain one deadline across
retries and `INFINITE` has no deadline.

| Emulator validation | Result |
| --- | --- |
| Invalid argument range, incorrect size field (20-byte `MSGQUEUEOPTIONS`, 28-byte `MSGQUEUEINFO`) or zero message size at creation | `ERROR_INVALID_PARAMETER` |
| Guest count limit reached | Wait according to timeout. Zero count means unlimited. |
| Host limits exceeded (65,536 entries including empty messages, 64 MiB payload per queue) or handle space exhausted | `ERROR_OUTOFMEMORY` |
| More than 65,535 readers or writers | Clamp the corresponding 16-bit info field only. Keep exact live counts. |

Lazy image allocation errors propagate to the kernel. Malformed-input error
codes have not been verified on CE hardware.

### PocketPC device identity

`DEVICE_ID` stores independent Preset and Platform byte arrays. The per-launch
Preset override applies to PocketPC, leaves the shared registry identity and
owner unchanged, and is ignored on Gizmondo. Existing settings and backups
default to an empty override; Android preserves it when editing other fields.
The IOCTL accepts a 20-byte header-only probe as well as a zero-`dwSize` query,
returns the required size in `dwSize`, and leaves the payload untouched during
size negotiation. Successful identity retrieval clears the probe error.
[Per-game identity settings](OPTIONS.md#misc-and-device-identity)

## Snapshots and validation

Runtime grouping does not define the snapshot format. Keep the serialized
field tags stable when changing `LaunchQueue`, `DisplaySync`, `StreamFlags`
or `WindowCreation`. A suspended child takes precedence over a queued launch.
Restore the active draw owner and guest counters, but discard pending host
upload work. A successful FILE seek drops the pushback byte and EOF while
preserving the sticky error. Closing the handle clears all three.

Run `python3 tools/check-jni.py` after changing NativeBridge. It compares
static Kotlin declarations with JNI exports, including arguments and returns.
The source check does not exercise ART, packaging, nullability or callbacks.

The shared restore pipeline checks device identity, file/mapping roots,
provider ownership, heap allocations, callback roots, threads and graph
references before adopting restored state. Parsed metadata, presentation
caches and host polling hints are rebuilt. Supported WinINet providers
capture logical handles and buffered response data. An active transfer
resumes only through its captured bytes, then reports a connection abort.
See [handle coverage](SNAPSHOTS.md#handle-coverage).
[Restore pipeline](SNAPSHOTS.md) · [WinCE record registry](SNAPSHOT-WINCE-FORMAT.md)

The [native CE6 tests](../crates/pocket-core/tests/ce_image_guest.rs) use an
extracted ARM image in `POCKETHLE_CE_IMAGE`. With Explorer, Pocket Word and
Media Player installed, run
`cargo test -p pocket-core --features unicorn --test ce_image_guest original_ -- --ignored`
to check shell restore, editor creation and player initialization. This
does not exercise media playback. Unit fixtures exercise
PE, VFS, handles, callbacks, memory and restore independently of image
availability. See [validation evidence](testing/README.md) for test scope.

### Input ownership

ShellKeyboard keeps a deferred show request across temporary loss of focus.
Dismissing the panel cancels that request. A touch that dismissed the panel
still owns the matching pointer release. WindowAux pairs a low-level keyboard
hook with its desktop registration and matches callback returns by thread,
thunk and saved stack pointer, even after unregistration.
