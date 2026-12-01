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

The runtime loader retains its existing section pager, native arithmetic/copy
helpers, import policy and attach/detach transactions. Forwarded names and
ordinals resolve through the same dependency graph before guest code runs.
Cycles, missing DLLs and missing symbols fail loading and unwind newly mapped
images. Published HLE exports remain HLE providers; unknown functions are not
replaced with successful callbacks. Native providers and module-local thunks
retain dependency ownership.

A DLL without relocations must occupy its preferred address. Its image and thunk
pages must be free. It still consumes a normal loader pool slot; unloading
returns that slot rather than inserting the ROM address into the pool.
`LOAD_LIBRARY_AS_DATAFILE` maps read-only resource sections without binding
imports, publishing executable exports or calling DllMain. Resource handles do
not satisfy a subsequent executable DLL lookup.

`image_metadata` holds versions, passive-image identities and pool-slot
associations separately from the existing mapped images and callback records.
`GetProcessVersion` reports the main image's subsystem version for the current
process. Other process IDs are rejected.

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
Executable invocation, type compilers and unsupported descriptor operations
return an error HRESULT. This does not implement MFC OLE or execute type-library
metadata as code.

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
Find handles retain each entry’s metadata and only consume it after successful
output publication. The enumeration record is `0x0204`, version 2.
Aliases and reopened files observe the same values. RAM identities and portable
mount-relative creation-date overrides have their own snapshot record.

The CE MIKE/EKIM hive reader is separate from desktop REGF. It validates indexed
allocation tables, cell lengths, chains, UTF-16, duplicate names, recursion and
decoded-size limits. Unsupported registry value types retain their original type
and bytes. `RegSetValueExW` keeps complete values up to the bounded 1 MiB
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

BSTR allocation uses the ordinary guest heap with the byte-length prefix and
UTF-16 terminator. Length-based allocation preserves embedded zeros and odd byte
lengths. Copies are bounded and chunked; failed publication releases the acquired
BSTR or COM reference through its existing owner. There is no second string table.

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
| `0x030d` | Process console streams, view and callback association |
| `0x030e` | Applied device settings and synchronization caches |
| `0x0718` | Image versions, passive-image identities and loader slots |
| `0x0844` | Active standard control-panel form and continuation |

All are version 1 extensions. Permanent IDs and ownership rules are documented
in [the WinCE record registry](SNAPSHOT-WINCE-FORMAT.md).
The [lifecycle contract](WINCE-LIFECYCLE.md) owns DLL/COM callback semantics.

Primary references: [PE/COFF](https://learn.microsoft.com/en-us/windows/win32/debug/pe-format),
[CE SetFileTime](https://learn.microsoft.com/en-us/previous-versions/ms912828(v=msdn.10))
and [CEDB CeMountDBVol](https://learn.microsoft.com/en-us/previous-versions/windows/embedded/aa517177(v=msdn.10)).
