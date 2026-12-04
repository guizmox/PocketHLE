# WinCE callbacks, native COM and synchronous sends

These services live in `pocket-kernel` and `pocket-winceapi`; Desktop and Android
use the same implementation. They do not change game input or presentation.

## DLL and thread ownership

The existing native loader owns dependency graphs, image mappings, resident RAM
charges and attach/detach transactions. An active module transaction pins its
current image and cleanup group. A DLL thread/process notification sequence pins
all loaded images until its continuation returns. This prevents a nested unload
from unmapping code whose outer callback still needs to return. It does not make
cross-thread synchronization inside DllMain safe.

Unloading removes runtime thunks only from that module's actual resident regions.
The existing slot allocator, dependency rollback, notification opt-outs and VFS
loader remain authoritative. No alternate module loader is used by COM.

Classic CE profiles publish process/thread IDs into KData at offsets `+12`/`+8`.
The thread ID calculation is shared with coredll. The host cache is updated only
after the guest write succeeds and is invalidated when scheduler state is
restored. PocketPC and Gizmondo retain their existing KData publication policy.

## Native COM activation

`CoCreateInstance` retains the existing DirectShow, MSXML and media-player class
providers. Other registered classes and `CoGetClassObject` resolve
`HKCR\CLSID\{guid}\InprocServer32`, load the guest DLL through LoadLibraryW and
call its real `DllGetClassObject`. The native broker activates in-process
servers. Native factories decide whether to accept the caller's validated
aggregation pointer. Remote activation and out-of-process servers remain
unsupported.
Successfully resolved native servers have a process-lifetime loader pin.

`CoInitialize`/`CoInitializeEx`/`OleInitialize` track per-thread initialization
counts and apartment models. Matching nested initialization returns `S_FALSE`;
model changes fail. This bookkeeping does not implement apartment proxies or
cross-apartment marshalling.

Activation, `OleRun` and binding reference operations reuse the existing
256-byte WinCE guest continuation frames. Each operation has one frame-owned
temporary buffer. Host-side scopes store only the thread, original SP and actual
IUnknown references that must be released; they do not copy CPU continuations.
Interface results are published only after callbacks finish and the caller's
output buffer is revalidated. Task-memory allocation/reallocation uses the
common checked coredll allocator. GUID string APIs share one byte-order codec.

`OleRun` queries `IRunnableObject`, invokes Run when available, and releases the
queried interface while preserving Run's HRESULT. An unavailable optional
interface needs no Run transition.

## Binding contexts and memory streams

`CreateBindCtx` implements IUnknown, bound-object retention/revocation, binding
options and named object parameters. Register/get operations call the object's
real AddRef; removal and final destruction call real Release. Generation and
revision checks prevent a callback from committing into a reentrantly destroyed,
replaced or modified context. A context holds at most 128 references. Running
object tables and parameter enumerators fail explicitly.

`CreateStreamOnHGlobal` owns an IStream object and a shared HGLOBAL backing.
Clones share bytes and storage lifetime but have independent cursors/reference
counts. Read, write, seek, resize, stat and copying between these memory streams
are implemented. Growth allocates and copies before replacing the old block.
The last stream frees the backing only when `fDeleteOnRelease` requests it;
otherwise the caller can retrieve the current handle with GetHGlobalFromStream.
Commit/Revert have no deferred transaction to flush or roll back. Region locks
and CopyTo into an arbitrary native IStream fail explicitly.

Object/vtable pairs use one allocation from a shared factory. Live objects,
backings, callback frames and temporary buffers are protected from guest
allocator APIs. Object/backing quotas are 4096; native callback scopes are bounded
to 128. Typed page-in OOM and continuation failures propagate to the common
emulation diagnostic rather than becoming successful null results.

## Completion and exceptional exits

A normal return frees frame-owned buffers and transfers only a successfully
published interface reference. A nonlocal return first invokes the real Release
methods of abandoned native scopes, then uses the shared callback-unwind owner
to retire their guest frames. Leases are removed before entering Release so a
second nonlocal exit cannot release the same reference again.

ExitThread/TerminateThread abandon their native stack; they do not fabricate
calls into it. HLE continuation storage and apartment metadata are retired with
that thread. Process exit drops process-owned COM storage and module pins.
This does not promise C++ destruction or recovery from a native method that
violates COM's reference/exception contract.

## Focus and GUI queues

GetFocus and SetFocus's previous-focus notifications use the calling GUI
thread's focus. The current foreground control must not be reported as another
thread's previous focus. Original CE6 Explorer initializes its taskbar on a
worker while its desktop thread waits for that startup to finish; sending the
desktop a synchronous WM_KILLFOCUS at this point deadlocks initialization.
Same-thread WM_KILLFOCUS/WM_SETFOCUS callbacks retain their synchronous, nested
continuation behavior. Ordinary object waits still do not pump sent messages.
See [GetFocus, CE 5](https://learn.microsoft.com/en-us/previous-versions/windows/embedded/ms929240(v=msdn.10)).

## Synchronous window sends and waits

`SendMessageTimeout` accepts CE's `SMTO_NORMAL`. Same-thread sends call the actual
procedure synchronously and ignore the timeout. Cross-thread sends are queued
for the window's owning thread, serviced by GetMessage, PeekMessage, MsgWait and
normal SendMessageTimeout waits. Cross-thread DestroyWindow follows that same
owner-thread route. Ordinary object waits do not pump sent messages.

Pending sends contain scalar ownership/result metadata. Their register state
belongs to the scheduler's existing NotifyMessageFrame. Deadlines belong to
`wait_deadlines` and use the checkpointable guest clock, never a saved host
Instant. Timeouts leave the caller's result buffer unchanged; late callbacks
cannot overwrite a timeout. A vanished recipient or abandoned receiver callback
fails/wakes the sender. Sender cancellation retires its pending request without
writing into its abandoned stack. Pending sends/callbacks are bounded to 256/128.
Broadcast SendMessageTimeout is explicitly unsupported.

Combined object/message waits share a read-only readiness predicate with the
scheduler. ANY wakes on either source; ALL requires matching queued traffic and
all objects. Inspection does not consume an event, message or timer. Invalid
waits and normal completion remove their retained wake-mask/deadline state.

## Snapshot records

| Record | State |
| --- | --- |
| `0x0308` v1 | Apartment counts, pinned native servers and native reference scopes |
| `0x0309` v1 | Memory-stream objects, shared backings and independent cursors |
| `0x030a` v1 | Binding contexts, options and retained references |
| `0x0602` v1 | Pending sends, callback associations and combined-wait masks |

Guest heap/CPU memory and existing export/scheduler records retain frame bytes,
vtable addresses, temporary data, registers and deadlines. Restore checks quotas,
allocation sizes, unique storage ownership, canonical frame roots, threads,
module pins and send/scheduler associations before replacing live state. KData's
host identity cache is rebuilt. The independent records do not change unrelated
GDI, device or graphics payloads. See [the format reference](SNAPSHOT-WINCE-FORMAT.md).

## API references

- [CoCreateInstance, CE 5](https://learn.microsoft.com/en-us/previous-versions/windows/embedded/ms863893(v=msdn.10))
- [CoGetClassObject, CE 5](https://learn.microsoft.com/en-us/previous-versions/windows/embedded/ms863902(v=msdn.10))
- [OleRun, CE 3](https://learn.microsoft.com/en-us/previous-versions/ms935085(v=msdn.10))
- [CreateStreamOnHGlobal, CE 5](https://learn.microsoft.com/en-us/previous-versions/windows/embedded/ms864401(v=msdn.10))
- [SendMessageTimeout, CE 5](https://learn.microsoft.com/en-us/previous-versions/windows/embedded/ms939981(v=msdn.10))
