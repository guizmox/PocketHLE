# Windows CE device services

These services belong to the shared backend. Selecting a CE image/profile or
exposing frontend controls is a separate integration step. PocketPC and Gizmondo
keep their existing launch, graphics and input policies.

## Ownership and API-set registration

`HandleTable` carries one shared `ce_services::Context` per emulated device.
Clones and child processes retain that context explicitly; reconstructing a
handle namespace does not acquire another namespace lock implicitly.

`CreateAPISet` copies bounded four-byte names, method addresses and signatures
from readable guest memory. Executable pointers are permission-checked before
publication. The selected device ABI determines signature width:

| Backend ABI | Signature width |
| --- | --- |
| `ApiSetAbi::Ce5` (default) | 32 bits |
| `ApiSetAbi::Ce6` | 64 bits |

`configure_api_set_abi` is the backend configuration seam for a profile adapter.
A PE's minimum subsystem version is not used as evidence of its running OS.
Changing ABI while providers exist fails. Metadata retains the original width;
32-bit signatures are zero-extended without discarding 64-bit CE6 descriptors.

Each provider has a real owned `HandleObject::ApiSet` reference. Registration
checks ownership, ID/name collisions and supported registration flags. Query and
readiness reflect published providers. Duplicated handles share the provider;
closing the last reference retires it. API-set handles are not waitable. A
failed metadata update does not consume an owned reference or report successful
closure. Exiting the owner process withdraws its
providers and invalidates their aliases in other process namespaces.

Method addresses retain their owner's process identity. Their resident modules
and dependency closures remain pinned while references exist. The last local
provider close uses the same detach/collection transaction as `FreeLibrary`.
It does not introduce another DllMain continuation mechanism.

This registration service is not cross-process PSL argument marshalling.
Handle-based API servers, native kernel filesystem mounting and arbitrary CE
kernel-driver activation are not advertised as running providers.

## Notifications and device time

`CeRunAppAtEvent` retains owned names and event subscriptions in the device
context, independently of the subscribing process's memory and lifetime.
Registration cancellation uses normalized names and removes pending requests.
`CeEventHasOccurred` queues the corresponding command and optional suffix;
identical pending requests are coalesced. Registration, queue and string sizes
are bounded, with errors before partial publication.

Application delivery uses the existing `ProcessLaunch` runner and startup gate.
A request is consumed after reserving the child namespace. Allocation failure
keeps the request pending. An unavailable executable is diagnosed and dropped;
its subscription remains. Work per drain is bounded. Application launches obey
the existing `process_launch_enabled` policy.

The `\\.\Notifications\NamedEvents\name` form signals the existing shared named
event instead of creating a process. It remains usable without process-launch
support. No host executable is launched by this notification service.

`SetSystemTime` and `SetLocalTime` validate the calendar and adjust an emulated
UTC clock offset. They never set the host clock. GetSystemTime/GetLocalTime,
GetCurrentFT, CRT `time`, date/time formatting and scheduled application alarms
observe the same clock. Calendar validation and FILETIME conversion are shared.
Interval timers and scheduler deadlines retain their existing monotonic clock.
Snapshots retain the configured wall-clock offset; elapsed host UTC time keeps
passing while a snapshot is not running.

No network, power-source or hardware event is fabricated from unrelated API
calls. Providers can emit actual device events through the shared context.

## Device-manager boundaries and suspension

AFS names are bounded, case-insensitive, process-owned reservations with
monotonic indices. Ownership is checked on deregistration and names are released
on process exit. Reserving a name does not mount a filesystem.

`RegisterAFSEx`, `DeregisterAFS` and `ActivateDeviceEx` distinguish bad parameters,
missing handles/registry data and unsupported providers. REGINI validation uses
permission checks, bounded strings, a per-value limit and an aggregate budget.
Failed activation does not publish an active registry key or modify source
settings. The existing RegisterService/GetServiceHandle implementation remains
the authority for supported services and real stream devices.

`PowerOffSystem` parks its caller and suspends guest CPU execution across the
shared device. Frontend input polling, stop requests and checkpoint rendezvous
remain available without holding the execution gate. New guest input wakes the
device and emits its wake notification; input already queued at suspension does
not count as a new wake event. Process-owner teardown releases suspension.
Normal sessions use atomic hints for suspension, pending notifications and
provider presence instead of taking service mutexes per CPU slice or ordinary
wait-handle validation.

## SIP, resources and diagnostics

SIP enumeration reports the actual HLE keyboard and its CLSID. Selection accepts
that method and rejects unknown providers. Enumeration calls the guest through
the shared WinCE `Frame`, with its scratch allocation owned by that frame.
There is no SIP-specific saved register stack or continuation registry.

`SipSetDefaultRect` validates and stores the requested panel rectangle. The
keyboard renderer, hit testing, rotation and SipGetInfo use that geometry.
The default game keyboard geometry remains unchanged when no rectangle is set.

`SHLoadIndirectString` resolves literal text or a named module's numeric string
resource. It uses bounded VFS reads and passive PE resource parsing, without
running DllMain, binding imports or using another module's resource fallback.
Input/output aliasing and HRESULT errors follow the same publication path.

`RegisterDbgZones` retains bounded process-local module metadata. Invalid modules
or buffers do not replace registrations; module unload removes their metadata.
Native `__CxxThrowException` is a nonreturning failure boundary with bounded type
diagnostics and exit code `0xE06D7363`. It does not pretend to unwind native C++.
The existing MFC HLE exception unwinder remains separate and unchanged in scope.

## Callback storage and snapshots

The shared callback storage ABI is declared in `callback_frame`. Temporary
inspection/retirement plans read the existing guest heap and export roots;
they are not serialized state. Normal, nonlocal and forced thread cleanup use
those same owners. Forced termination validates roots, allocation identities and
aliases before freeing storage, and does not execute guest releases or write
restore guards into an abandoned stack. Export-table scanning is confined to
newly terminated threads, not ordinary slices or allocation calls.

| Record | Version | Owner |
| --- | --- | --- |
| `0x030f` | 1 | Shared API sets, notifications, AFS names, RTC offset and suspension |
| `0x0310` | 1 | Process-local debug metadata and parked power-call associations |
| `0x0845` | 1 | Optional SIP default rectangle |

Reconstructed processes must agree on one service image. Provider owners and
handle aliases are checked against the restored device namespace before
adoption. A contradictory image fails instead of replacing another process's
state. The temporary comparison image is released after device reconstruction.

The SIP rectangle is an independent optional record; adding it does not change
the original ShellKeyboard payload. Guest callback registers and scratch bytes
remain in the existing heap/export records. Host polling hints and suspension
input observations are reconstructed rather than serialized.

See [the record registry](SNAPSHOT-WINCE-FORMAT.md),
[DLL/COM lifecycle](WINCE-LIFECYCLE.md) and
[metadata and stores](WINCE-METADATA-AND-STORES.md).
Primary notification contracts:
[CeRunAppAtEvent](https://learn.microsoft.com/en-us/previous-versions/windows/embedded/ms908102(v=msdn.10))
and [CeEventHasOccurred](https://learn.microsoft.com/en-us/previous-versions/windows/embedded/ms908075(v=msdn.10)).
