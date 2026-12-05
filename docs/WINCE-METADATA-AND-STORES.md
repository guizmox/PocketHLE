# CE image metadata, stores and system applets

This is the implementation reference for the shared native backend. Desktop and
Android use these kernel/API owners; frontends do not interpret PE metadata,
registry hives, database records or console commands.

## Images and runtime DLLs

`pocket-pe` reads PE subsystem versions, resources, exact named export ordinals,
export forwarders and CE packed `.pdata` instruction-set flags. The entry mode is
cached before lazy image sections relinquish their byte buffers. ARMNT retains
its own instruction-set rules. Subsystem version describes the image's minimum
OS requirement, not the OS version advertised by the device.

Some reconstructed CE ROM modules contain ARM code but retain a MIPS R4000
COFF machine tag. Import scanning, launcher metadata and execution share
`pocket-pe` architecture recovery: a CE GUI PE32 must have a bounded, complete,
sorted packed exception table whose function ranges lie in executable file data,
with ARM instruction evidence at the described function starts. A machine tag or
an isolated opcode alone is insufficient. Unsupported or ambiguous tables keep
their declared machine; genuine MIPS records are not accepted as ARM. ARM/Thumb
entry mode follows the recovered function metadata. This uses the documented CE
4+ IMAGE_CE_RUNTIME_FUNCTION_ENTRY format, not a game/device filename rule:
https://learn.microsoft.com/en-us/previous-versions/windows/embedded/ms879748(v=msdn.10)

The supplied CE 4.2 archive demonstrates this mismatch in coredll.dll,
explorer.exe and gwes.exe. Recovery changes the in-memory execution metadata,
never the installed PE headers or original image. Resource-only modules without
this evidence retain their declared architecture. Unrecognized system-core
errors name the actual file and describe the declared PE architecture rather
than reporting the diagnostic sentence as a filename.

System API ordinal-name discovery validates export tables, indices, names and
forwarders without binding the exported code/data. Direct targets in reserved
image ranges are metadata only: reconstructed CE4 coredll data exports can retain
original data RVAs after their RAM section was rebased. The runtime DLL linker
still requires mapped targets. Both uses share the export validator; discovery
does not patch guest addresses or turn an unusable native target into executable
code. Impossible out-of-image/unmapped targets and missing named addresses still
fail validation.

The runtime loader retains its existing section pager, native arithmetic/copy
helpers, import policy and attach/detach transactions. Forwarded names and
ordinals resolve through the same dependency graph before guest code runs.
Cycles, missing DLLs and missing symbols fail loading and unwind newly mapped
images. Published HLE exports remain HLE providers; unknown functions are not
replaced with successful callbacks. Native providers and module-local thunks
retain dependency ownership.

A DLL without relocations uses its fixed section addresses. Extracted ROM DLLs
can place writable sections inside the low process slot. The image loader bounds
the initial private heap and thread-stack arena below the first such section.
Each DLL's actual sections are mapped and charged when it loads. It still
consumes a normal loader pool slot, which unloading returns to the pool.
`LOAD_LIBRARY_AS_DATAFILE` maps read-only resource sections without binding
imports, publishing executable exports or calling DllMain. Resource handles do
not satisfy a subsequent executable DLL lookup.

`image_metadata` holds versions, passive-image identities and pool-slot
associations separately from the existing mapped images and callback records.
`GetProcessVersion` reports the main image's subsystem version for the current
process. Other process IDs are rejected.

CreateProcess accepts a NULL PROCESS_INFORMATION, as used by the native CE
shell to launch Help. The child still goes through the normal VFS validation,
loader/startup transaction and host process owner. Unreturned process/thread
handles close through the common handle lifecycle before startup is released.
Non-NULL outputs are validated before queueing and checked again at commit.
The VFS-resolved executable and the WinMain command line are separate. A NULL
command line reaches the child as an empty string, keeping launchers' default
profiles usable.
GetDesktopWindow returns the native desktop recorded by RegisterDesktop when
present, preserving HWND identity with GetWindow enumeration. Unregister and
destruction retire the association; a device without a native shell keeps the
existing synthetic desktop fallback. This prevents a second context Help launch
when Explorer compares its desktop against GetDesktopWindow.
The private image defaults also supply a missing `HKCR\help` / `ShellFolder`
association with ShellDocObjectView when PEGHELP, SHDOCVW and MSHTML are present.
Without it, the tested CE6 SHDOCVW selects a URL-folder view whose native creation
unconditionally returns E_FAIL, before activating MSHTML. Existing associations
and native COM registrations retain priority. The association is installed once,
transactionally, including on an existing private device; a subsequent user
deletion is not undone. Other browser protocols are not registered by this fix.

LoadStringW preserves the counted STRINGTABLE payload, including embedded or
trailing NUL units, in both copy and pointer modes. Resource-to-dialog captions
still stop at their terminator. This distinction matters to callers that append
a filename using the returned count.

Shell document navigation keeps IHlink's target moniker and in-document location
separate. BrowseObject binds the moniker; the active view's IHlinkTarget receives
the location through Navigate. Locations need not be URL fragments or query
components, and are not appended to an already canonical moniker. The existing
checkpointable COM frame owns active-view/target references and temporary data.
Transferred IHlink strings are freed before reentrant navigation; native errors
propagate through the common scope cleanup.

`SHGetShortcutTarget` shares the CE shortcut decoder used by ShellExecute and
the bounded VFS metadata reader, including share checks and handle cleanup.
It returns the target with its quotes and arguments in a checked UTF-16 output
buffer. Invalid input, malformed/missing files and insufficient buffers fail
without publishing a partial target. PEGHELP uses this API to build its native
contents links; neither HTML content nor document pixels are synthesized.
API contract: [SHGetShortcutTarget (Windows CE 5.0)](https://learn.microsoft.com/en-us/previous-versions/windows/embedded/aa453705(v=msdn.10)).

## Type libraries and Automation

The MSFT reader is metadata-only. It bounds source bytes, decoded text, types,
functions, parameters, implementation references and recursive type descriptors.
ANSI identifiers share the CRT's reversible CP1252 codec. Runtime caches also
bound the combined decoded allocation size, so compact overlapping source tables
cannot produce an unbounded collection of expanded libraries.

`LoadTypeLib[Ex]` reads a standalone library or an embedded `TYPELIB` resource
through the VFS. Registry lookup/registration and `DispGetIDsOfNames` share the
same metadata. ITypeLib/ITypeInfo references, parent-library leases and descriptor
allocations belong to `com.automation`. Object and vtable occupy one protected
allocation using the common COM factory. Descriptor creation publishes ownership
only after all allocations and the output write succeed. A dispatch guard frees
unpublished blocks on every return path.

Metadata operations provide identity, type/function descriptions, names,
implementation references, documentation names and containing-library lookup.
`ITypeInfo::Invoke` and `DispInvoke` bind named/reversed VARIANT arguments to
validated native vtable entries using the CE ARM packed argument ABI. Native
callbacks use the existing checkpointed COM frame, not host closures. Retval
BSTR/interface ownership transfers to the caller, or is cleared through the
shared VariantClear path if ignored or failed. Result buffers are checked again
after the guest callback before ownership is published. Unsupported calling conventions,
types, optional/default arguments and descriptor operations return explicit
HRESULTs. This does not implement MFC OLE or a type compiler.

Snapshots store each live source library once, interface references and descriptor
owners. Restoration reparses bounded sources, validates parent references and
checks that every protected allocation exists and has one system owner. Parsed
host pointers and Arc addresses are never replayed as guest objects.

## VFS and registry

Internal bounded reads use ordinary VFS opens and close their descriptions on all
paths. Internal store writes prepare a unique sibling file, write/flush/close it
and publish through VFS namespace contracts. Failed publication removes only the
temporary file it created. Share leases, read-only overlays, RAM charges and host
volume quotas remain in the common VFS. Replacing publication never deletes the
old destination first; source overlay whiteouts are prepared before publication.

File times use actual host metadata where supported. Hosts without writable
creation dates keep that field in shared VFS metadata. CE's RAM object store has
one timestamp per file identity, readable through all three FILETIME outputs.
`SetFileTime` validates all supplied fields and write access before mutation.
Wildcard enumeration indexes host names only for the lifetime of the search,
so sibling metadata queries reuse case resolution without holding a cache across
calls. Exact spelling takes priority over an ASCII-folded match within a mount.
Permission checks, saved attributes, creation times, whiteouts and mounted
volume roots still use the ordinary VFS metadata path.
Find handles retain each entry’s metadata and only consume it after successful
output publication. The enumeration record is `0x0204`, version 2.
Aliases and reopened files observe the same values. RAM identities and portable
mount-relative creation-date overrides have their own snapshot record.

Shell icon queries resolve shortcuts and read the selected icon groups through
the VFS. Large and small variants use a single resource directory from each
source file per query. A caller-owned icon and the borrowed shell image list
share the decoded source image before their respective ownership is applied.


The CE MIKE/EKIM hive reader is separate from desktop REGF. It validates indexed
allocation tables, cell lengths, chains, UTF-16, duplicate names, recursion and
decoded-size limits. Unsupported registry value types retain their original type
and bytes. Key metadata stores a one-byte UTF-16 name length, one-byte unused
character count and two-byte flags, not a DWORD character count. Reused name
storage is range-checked but never decoded or appended to the key name. This is
shared by CE4/5/6 rather than selected by an image/profile exception. A corrupt
system hive is reported with its source filename. The field layout is also
documented by hvtool's key reader:
https://github.com/nlitsme/hvtool/blob/7093a5c125bdc0d78d23adf9afe6801a8ae25b1d/tools/hvtool.cpp

`RegSetValueExW` keeps complete values up to the bounded 1 MiB
API limit; invalid buffers or larger values fail before publication instead of
being silently truncated. Hive installation reads through the VFS, stages a complete isolated
registry delta and commits with the existing conflict/quota checks.

Durable control-panel updates additionally retain the device lock and sufficient
RAM charge for both old and new states until registry publication succeeds.
Failure preserves the previous live values and releases staged storage.
Registry persistence remains device-owned; per-process handles and volatile
overrides remain in their existing snapshot record.

## CEDB

The existing Contacts database and its handle namespace retain priority. Other
volumes use typed properties, database/record OIDs, predefined multi-property
sorts, unique keys, seek operations and process-local cursors. Supported values
include signed/unsigned integers, FILETIME, UTF-16 text, blobs, BOOL and double
bit patterns.

Volume I/O uses bounded VFS files and atomic publication under the common CEDB
store gate. Paths are normalized before deriving a volume GUID. Opening malformed
or inaccessible storage does not silently replace it. OIDs, names, flags, types,
record sizes and sort constraints are validated before publication. This is a
PocketHLE typed-volume format, not a parser for arbitrary native CEDB/EDB files.

Snapshots retain mounted volumes, mount reference counts, contents and cursor
positions in a separate record. Host writes are deferred to the existing
rollback-capable snapshot installation transaction. RAM volume bytes already
belong to the RAM filesystem record and must agree with the database record.
Several restored processes cannot publish contradictory versions of one file.

## Console and control panel

`CON:` owns a bounded screen, line editor, Unicode queue, history, EOF and
interrupt state. `NUL:` is a real discard/EOF device. VFS descriptions are shared
by duplicates and inherited process contexts; stream paths and close flags stay
process-local. `freopen` keeps the stable CRT stream identity. Classic CE
console redirection uses the shared ANSI codec; the existing game profiles keep
their wide CRT file-output encoding. Input without a
committed line parks at the original call instead of reporting EOF.

The guest command interpreter still parses commands and batch files. Console
windows use the existing GDI/classic compositor. Only the active console's input
is serviced; modal dialogs and other windows retain their input. Interrupt
callbacks use the shared WinCE guest frames and typed error propagation.
Independent device and process records retain screen/input state, aliases,
redirection, callbacks and view ownership across snapshots. Process teardown
releases view ownership without clearing a newer owner's claim.

For classic CE profiles, `cplmain.cpl` resources are mapped passively and its
standard CPlApplet entry is supplied by HLE. Owner, Display, Keyboard, Mouse,
System, Volume/Sounds and Input Panel pages use common controls and real device
settings. Applying a form validates it completely before a durable registry
transaction. Sound previews read selected WAV files through the VFS and use the
existing audio mixer. Device memory figures come from the actual emulated memory
division. Console/CPL windows and callbacks retain separate snapshot owners.

Profile selection and frontend controls remain frontend responsibilities. These
backend additions do not change the default game graphics or input profile.

## Additional CE API contracts

BSTR allocation uses the ordinary guest heap and the CE header, with the byte
length immediately before the payload. Reads validate the length and readable
extent of module-static strings. Only heap-owned strings can be freed. The
allocator also recognizes the older checkpoint header with only a length word.
Length-based calls preserve embedded zeros and odd byte lengths. Bounded copies
release their allocations if publication fails.

`CeOidGetInfo` resolves existing Contacts and typed database objects. It returns
legacy database or record metadata; host files do not acquire object-store OIDs.
The Contacts and typed-store allocators are independent: an ambiguous OID fails
with invalid-data rather than choosing an unrelated object. Compound sort data
that cannot fit the legacy structure fails explicitly. Existing database snapshots
retain the data; this query creates no new persistent state.

`OpenThread` duplicates an existing live thread handle. File replacement uses the
shared VFS transaction and its sharing checks. RAS enumeration reads the private
registry; WinInet option queries observe the actual connection gate. Neither
creates a second provider or persistence path.

Certificate-store, SSPI, DPAPI, adapter and TAPI entry points expose explicit
unavailable-provider results where no provider exists. They do not fabricate trust,
encryption, credentials, adapters or telephone lines. Unsupported region assignment
and IME operations also fail explicitly; export availability is not a claim that
every operating-system service is implemented.

## Snapshot records

| Record | Owner |
| --- | --- |
| `0x0207` | RAM file dates and host creation-date overrides |
| `0x0208` | Shared console devices and VFS descriptions |
| `0x030b` | Typed CEDB mounts, contents and cursors |
| `0x030c` | Automation source metadata, interfaces and descriptors |
| `0x0318` | Guest SAFEARRAY allocation ownership |
| `0x030d` | Process console streams, view and callback association |
| `0x030e` | Applied device settings and synchronization caches |
| `0x0718` | Image versions, passive-image identities and loader slots |
| `0x0844` | Active standard control-panel form and continuation |

The SAFEARRAY record is version 2. Its scoped decoder also accepts the
version 1 vector representation. The other records in this table are version 1.
See [the WinCE record registry](SNAPSHOT-WINCE-FORMAT.md).
The [lifecycle contract](WINCE-LIFECYCLE.md) owns DLL/COM callback semantics.

Primary references: [PE/COFF](https://learn.microsoft.com/en-us/windows/win32/debug/pe-format),
[CE SetFileTime](https://learn.microsoft.com/en-us/previous-versions/ms912828(v=msdn.10))
and [CEDB CeMountDBVol](https://learn.microsoft.com/en-us/previous-versions/windows/embedded/aa517177(v=msdn.10)).

## Native property sheets

`PropertySheet[W]`, `CreatePropertySheetPage[W]` and `DestroyPropertySheetPage`
share USER dialog creation, modal pumping, controls and destruction. Page handles
own bounded descriptor copies, including application extension bytes and copied
resource names/titles. The optional parent reference count is acquired and
released with that copy. Failed preparation rolls back unpublished allocations;
explicit handles are not consumed by an invalid header.

Standard modal/modeless sheets support lazy page creation, tab selection,
Apply/OK/Cancel and wizard Back/Next/Finish notifications with native veto
results. Page CREATE/RELEASE callbacks use guest continuations. Normal window
destruction delivers page callbacks; forced thread/process retirement frees
owned storage without entering abandoned guest stacks. Descriptor and template
allocations are protected against application allocator APIs.

Supported sheet messages cover selection, changed/unchanged state, Apply,
wizard buttons, button presses, tab/current-page queries, dialog-key forwarding
and Unicode titles. Wizard97 watermark/header layouts are rejected rather than
reported as supported. This is a shared CE/PocketPC backend; it does not add
frontend-specific dialog state or a second window compositor.

`EnableWindow` on another UI thread reuses synchronous USER sends, with bounded
waiting and cancellation. The target thread performs the same focus, capture and
WM_CANCELMODE/WM_ENABLE transitions as a local call.

`CeGenRandom` and `CryptGenRandom` obtain bounded bytes from the host OS entropy
source after validating the complete writable destination. CryptoAPI also checks
the provider handle. No deterministic CRT seed or host RNG handle is retained in
a checkpoint. Bytes already produced are ordinary guest RAM.

`RasValidateEntryName[W]` validates CE names and checks duplicates in the existing
case-insensitive private RAS registry. `RasEnumDevices[W]` publishes zero devices
because no RAS modem, direct-link or VPN driver is installed; host HTTP/RFCOMM
providers are not RAS devices. These calls do not configure a host modem.
`GetOwnerProcess` uses the existing process pseudo-handle: each emulated thread
remains in its owning process; no host process handle is exposed.

## Native image application controls

Native COM activation accepts an in-process server whenever `CLSCTX_INPROC_SERVER`
is included in the supported location mask (`0x17`: in-process server/handler,
local server and remote server). Allowing an alternative location does not
prevent use of that registered DLL; it does not enable an out-of-process server.
Requests without an in-process server or with unsupported flags fail before
allocating callback state. Factory and interface ownership use the existing native
COM continuations and release paths.

Command bands borrow the supplied image list and draw header images through GDI.
Destroying a band does not destroy that list. `CommandBar_AddBitmap` ignores its
reserved trailing parameters, as the original CE6 common-control library does.
CE `TB_SETTOOLTIPS` copies bounded strings indexed by referenced image numbers;
unreferenced array entries need not contain valid string pointers. No guest
string address is retained. The shared control overlay displays help while a
toolbar button is held and removes it when capture is cancelled or released.

`RegQueryValueExW` resolves `REG_MUI_SZ` resource locators through the private VFS
and returns the localized `REG_SZ`, including ordinary size-query and insufficient
buffer behavior. Resource lookup neither executes a DLL nor modifies the stored
registry value. `SHLoadIndirectString` shares the same resource reader.

Window creation and superclass lookup share the case-insensitive class resolver.
Invalid `GetWindowLongW`/`SetWindowLongW` targets do not publish per-window state.
Command-bar item lookup uses the button index and validates the stored HWND;
command-band containers forward toolbar notifications to their parent. Menu-band
layout shares the menu renderer's title measurements.

GDI background setters return the previous attribute as required by their APIs.
`SetBkMode` rejects invalid modes without changing the DC. In particular native
RichEdit uses that return value to decide whether its off-screen drawing setup
succeeded; it is not replaced by a simplified HLE editor.

Both `CLSID_FilterGraph` and `CLSID_FilterGraphNoThread` use the shared DirectShow
object owner, decoder and snapshot state. Interface calls execute on the guest
caller; decoding workers own their host buffers. There is no second graph engine
or duplicated media checkpoint format. See Microsoft's
[Filter Graph Manager contract](https://learn.microsoft.com/en-us/windows/win32/directshow/filter-graph-manager).

Synchronous `SendMessageW` calls to another thread use the same owner-thread
queue, cancellation and serialized callback frames as `SendMessageTimeout`.
Reciprocal sends service incoming calls while waiting and return the actual
window procedure result, including zero, without interpreting it as an HWND.
Built-in delivery shares the local dispatcher rather than re-entering the queue.

Automation `VariantInit`/`VariantClear` share one implementation for coredll and
oleaut32. Scalar and borrowed variants do not release their pointees; owned BSTRs
use the existing string allocator. Owned interface variants transfer their
reference to the native COM continuation before invoking guest `Release`, so
reentrance, exceptions and checkpoints use the existing lifetime machinery.
The shared SAFEARRAY implementation supports scalar and string elements and
VARIANT elements containing scalars, BSTRs or borrowed values. Bounds follow
the CE descriptor order. Copy operations duplicate owned strings and preserve
the source, while destruction releases owned strings and respects array locks.
Deep copies of nested owned arrays, records and interface elements remain
unsupported. Native class factories receive validated aggregation pointers and
decide whether their server supports aggregation. The broker owns the factory
reference but borrows the outer unknown during construction.

`FreeLibraryAndExitThread` completes the existing DLL detach transaction before
entering the existing thread-exit path. Its exit code is retained by the module
callback frame, including a checkpoint taken during `DllMain`; it introduces no
additional persistent state or alternate unload path.

The shared FFmpeg graph exposes its actual combined source/decoder/output
pipeline through IEnumFilters. Each enumerator has its own cursor and reference;
returned filters and graph descriptions retain the same graph owner. Next,
Skip, Reset and Clone validate outputs before changing references or cursors.
An unloaded graph is empty; adding its pipeline invalidates pre-load cursors.
Optional filter interfaces and pin enumeration remain explicitly unsupported.
Audio-only graphs do not advertise a loaded video renderer. StopWhenReady
prerolls through the existing worker without advancing the clock or submitting
audio, then retains the picture and stops the graph.

IBasicAudio volume and stereo balance use the shared per-stream audio mixer,
including PCM already queued for playback. Volume accepts -10000 to 0; balance
accepts -10000 to 10000 and attenuates only the opposite channel. Invalid values
and inaccessible getter outputs return HRESULT errors without changing controls.
Final graph release drops its output transport as well as its COM allocations.
Balance has an independent, bounded snapshot section; the main graph schema stays
unchanged. Restoring checks graph identities before installing any WinCE state.

IMediaEventSink scalar notifications use a bounded FIFO and the existing window
message queue. Pointer-owning standard events are rejected until their lifetime
contract is implemented. Pending events use their own optional media section;
the main graph checkpoint schema is unchanged.

CreateErrorInfo returns real ICreateErrorInfo/IErrorInfo heads with one shared
reference count. SetErrorInfo owns a reference per guest thread; GetErrorInfo
transfers it. Native AddRef/Release callbacks, replacement, final CoUninitialize
and snapshots use the existing COM continuation. Thread retirement releases HLE
objects; it does not invent a forced guest destructor for arbitrary native
objects. Error strings use bounded host metadata and the common BSTR allocator
when returned to the guest.

Image defaults register MSDXM's supplied native transport/event classes only
when the server exists. These defaults are private, transactional, applied once,
and preserve supplied values. They do not execute registration DLLs. Native
playback uses the same decoder and media checkpoint state as other profiles.

### Experimental native document hosting

The shared ShellDocObjectView fallback is selected only when no native server is
registered for its class. Shell namespace and host-site interfaces have separate
COM identities, with shared guest-owned storage. It delegates parsing, binding
and drawing to the supplied MSHTML/URLMON DLLs, never a host browser. Native
class registrations retain priority. Private defaults can fill absent `help:`
and `file:` ShellFolder values, the local HTML content types, the browser zone
records and the ActiveX Compatibility root. Existing image/user values and
policy zones take priority. The compatibility root permits native per-class
lookup without setting compatibility flags. HTTP and other schemes retain
their configured associations. See [current browser limits](WINDOWS-CE.md#connectivity-and-current-limits).

Document references use the existing COM leases and callback continuations.
Closing deactivates and hides the view, detaches its site, closes the document,
then releases references; URLMON uses process-lifetime server pins. STGMEDIUM
cleanup honors pUnkForRelease, stream/storage ownership, heap/GDI allocations and
private-VFS file deletion. Unsupported medium types fail explicitly.

ANSI and Unicode WinINet calls share handles and host transports. Async send
completion is delivered once on the owning guest thread through the shared
callback frames; close and thread retirement cancel its metadata. Other status
notifications and a disk request cache are not implemented. InternetLockRequestFile
reports an unavailable cache file rather than fabricating a lock.

Shell system image lists use the existing GDI image lists, with paired small
and large indices. File metadata and DefaultIcon entries select resources
through the guest VFS. Their lists and referenced images travel with the GDI
snapshot. GDI text output honors TA_UPDATECP through the existing DC current
position, which is already saved with the DC.

USER paint regions remain owned until EndPaint, window destruction or thread
retirement. A bitmap-backed window DC still reports OBJ_DC; an application
memory DC reports OBJ_MEMDC. Explicit input contexts own logical per-thread
association/open state, not an IME composition engine. These resources use the
existing GDI, USER and snapshot owners across frontends.
