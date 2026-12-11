# WinCE image runtime

Windows CE images use the shared PE loader, CPU, WinCE dispatcher and session
manager. Start with [image setup](WINDOWS-CE.md) or
[architecture and contributor contracts](AGENTS.md). USER controls have a
[separate reference](WINCE-CONTROLS.md). Snapshot record IDs and versions are
defined in the [record registry](SNAPSHOT-WINCE-FORMAT.md).

## Image loading, DLLs and processes

- [Image adapter](../crates/pocket-core/src/ce_image.rs) validates the extracted
  tree and reads system exports, fonts, hives and fixed ROM data addresses.
  The selected profile configures the API-set ABI. The PE subsystem version
  describes the executable's minimum OS requirement.
- On device initialization, a CE 2.11 image with the Pocket IE executable,
  its browser components and `blank.htm` gets missing Pocket IE registry
  values in the private device. Imported values take precedence. The original
  guest DLLs must still contain valid native COM class tables.
- [PE loader](../crates/pocket-pe/src/lib.rs) uses validated packed CE
  `.pdata` to recover ARM execution metadata for certain reconstructed ROM
  modules with an incorrect MIPS COFF tag. It preserves ARM/Thumb entry state
  and leaves the installed image bytes intact. Export-name discovery accepts
  metadata-only addresses under the PE validator's rules. Executable imports
  require valid mapped targets.
- CE image DLL lookup uses exact guest paths through the mounted VFS.
  A bare name searches the application directory, Windows and the device
  root. Dependencies also search next to their importer in the guest
  namespace. The writable overlay and whiteouts apply to native modules
  and their MUI resources. An explicit path stays scoped to that location.
  An application launched from a mounted device directory searches that
  directory and then the mounted Windows directory. Standalone games
  outside a mounted device directory use their compatibility search roots.
- The [native loader](AGENTS.md#18-runtime-native-dependency-graphs) binds
  imports and forwarders through one dependency graph. It tracks exact
  mapped ranges and pool slots, rolls back failed loads, and pins live
  attachment, notification and dependency groups. `LoadDriver` and DLLs
  loaded with the CE no-paging flag use the same transaction with eager
  memory accounting. A datafile maps only resource sections, without
  imports, executable exports or DllMain.
- Fixed-address ROM DLLs feed the initial private slot bounds so heap and
  stack placements avoid known writable ROM section addresses. Runtime
  loading reads the CER1 metadata emitted by wince-extractor for split
  writable sections of fixed ARM DLLs. It places those sections at their
  recorded RAM addresses and translates their IAT and data export addresses
  in memory. Runtime mapping checks and charges each resident range. Thread exit releases
  stacks while thread handles remain waitable. DLL unload detaches before
  it releases mappings, RAM charges and slot identity.
  [Memory lifetimes](AGENTS.md#15-image-and-thread-memory-lifetimes)
- Child applications run with separate CPU, heaps and GUI state and share
  the device VFS, registry and service context. CreateProcess separates the
  resolved executable from the WinMain arguments. When PROCESS_INFORMATION
  is absent, the executor closes the unused handles before releasing the
  startup gate. Exited child processes become signaled after host teardown.

## Guest memory, exceptions and callbacks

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

## VFS and stores

The installed tree and writable overlay share a guest namespace. Keep
normalization, overlay precedence, whiteouts, access checks, sharing,
quotas and file timestamps in the [VFS contract](AGENTS.md#22-vfs-contracts-and-per-device-storage).
Parent and child aliases hold shared open descriptions and release their
share lease on the last close. Exact paths take precedence over compatibility
fallbacks. The basename index belongs to read-only mounts and is rebuilt
as host cache state. Directory enumeration reuses sibling lookups within
one search and advances after successful output publication.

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

HLE media and XML providers keep their existing classes. Other native
in-process COM classes resolve private `HKCR\CLSID\{guid}\InprocServer32`
and call the original `DllGetClassObject`. A successfully resolved server
has a process-lifetime pin. COM tracks per-thread initialization and
apartment choice. Proxies, cross-apartment marshalling and native
out-of-process activation are outside this broker's API surface.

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

Explorer registers the device desktop HWND. Shell execution resolves image
shortcuts, icons and file associations through the device VFS/registry.
Folder requests can use the same-process SHEL API set. Slot 9 uses the
provider's registered signature width to select its argument layout.
Fallback folder launch uses the image's Explorer executable.

The registered taskbar receives the native GWES window lifecycle and
activation notifications for the selected CE version. External windows
have device-unique handles with copied titles, styles and class icons.
An activation is applied by the process that owns the window. Taskbar
identities, queued notifications and pending activation survive a
checkpoint. The desktop rebuilds the cross-process view after restore.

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

Device notifications reuse process launch and named events. The virtual
RTC changes a shared UTC offset. Local time and time-zone queries use the
virtual UTC zone. Scheduler deadlines use the monotonic guest clock.
`PowerOffSystem` parks guest CPU work while the frontends continue
polling input and checkpoint requests. New input wakes the device.
SIP enumeration and geometry use the shared keyboard and guest callback
frames. Debug zones remain process-local. AFS name reservation and
ActivateDeviceEx validation do not mount a native filesystem or activate
arbitrary drivers. Provider-dependent APIs return explicit unavailable
results where their backing service is missing.

## Snapshots and validation

The shared restore pipeline checks device identity, file/mapping roots,
provider ownership, heap allocations, callback roots, threads and graph
references before adopting restored state. Parsed metadata, presentation
caches and host polling hints are rebuilt. Supported WinINet providers
capture logical handles and buffered response data. An active transfer
resumes only through its captured bytes, then reports a connection abort.
See [handle coverage](SNAPSHOTS.md#handle-coverage).
[Restore pipeline](SNAPSHOTS.md) · [WinCE record registry](SNAPSHOT-WINCE-FORMAT.md)

The [native Explorer test](../crates/pocket-core/tests/ce_image_guest.rs)
requires an original extracted ARM CE6 image. Unit fixtures exercise
PE, VFS, handles, callbacks, memory and restore independently of image
availability. See [validation evidence](testing/README.md) for test scope.
