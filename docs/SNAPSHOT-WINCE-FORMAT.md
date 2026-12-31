# WinCE record format (container version 12)

Imported Windows CE images, Gizmondo and PocketPC use this same process archive
on Desktop and Android.
The records capture process-owned state through the existing kernel, USER, GDI
and VFS resource owners; shared device state is coordinated by the session.

## Stream and ownership

The native section with required tag 3 uses version 12. Its payload is a
little-endian u16 record count followed by records with u16 ID/flags, u16 payload
version and u64 payload length, then the typed payload. Bit 15 marks required
records; the remaining ID has a domain byte and a field byte. These numeric
keys are permanent. Never renumber keys when inserting or rearranging fields.

Records are required unless their schema declares an explicit absent-state
default. An unknown optional record can be skipped; an unknown required record,
unsupported known version, changed required flag, duplicate/zero ID, missing required state, truncated/extra payload or size
violation fails decoding before resource reconstruction. The count is bounded
at 4096 and all headers/data share the existing 512 MiB limit. The containing
session also retains its cumulative budget, including ARM and graphics data.

The writer computes a small length directory, then writes each typed payload
directly to the existing buffered compressed stream. The reader uses a bounded
view per record. Neither side stages a complete WinCE byte buffer. ARM block
reading, compression, atomic slot replacement and child-process coordination
keep their existing path; children call the same session/WinCE record codec.

The reusable mechanism lives in `pocket-snapshot::fields`. Owners declare their
schema with `snapshot_fields!`; there is no second list of runtime capture or
restore assignments. In-memory snapshots remain typed objects.

## Evolution contract

1. An API behavior fix or a host-only cache change does not itself require a
   schema change. Avoid storing host deadlines, pointers or rebuildable caches.
2. A new optional record needs an explicit, semantically safe absent-state
   default (`field: Type = expression`). Current mandatory guest resources must
   never be defaulted away simply to accept a file.
3. A payload schema change bumps that record's version. A local `decode = path`
   handler can read an older version into a temporary historical DTO and convert
   it to the current value. Other records and the container remain unchanged.
4. If an old state cannot be represented faithfully, reject it explicitly.
   Subdivision does not guarantee that arbitrary future semantic changes are
   compatible. Never reuse an ID for different state.
5. Nested payloads still use fixed-integer bincode. Changing one of their fields
   is not automatically compatible: provide a scoped migration and test it.
   The record helper can be reused by a nested owner when finer isolation is
   needed. Shared device-domain, CPU, EGL and media section versions remain
   independently owned; this change does not stabilize all their payloads.

Format compatibility is not a promise of arbitrary execution compatibility.
A change to guest/native thunk semantics, device requirements or resource ABI
can still need an owner migration or explicit preflight rejection. Keep those
requirements checks and GPU/backend reconstruction validation; do not accept an
unrepresentable state merely because its record headers are understood.

The former monolithic WinCE 11 reader is removed. Development slots must be
recreated for this transition. Future changes should preserve the new format's
reference fixtures through explicit defaults or local conversions, rather than
bumping the whole WinCE container for a game fix.

## Compatibility checks

The record tests freeze a literal v1 wire record and check reading older data
with a new optional field, skipping new optional data, field reordering and a
u32-to-u64 version migration. Negative cases cover missing required data,
unknown required IDs/versions/flags, duplicates, oversized lengths and every
truncation point. A full session test adds an optional WinCE record and cold
restores that session, then checks required-record and old-container rejection.
Synthetic process fixtures exercise kernel, GDI and callback state. They contain
no game code or assets. Never silently regenerate them when a test fails.

## Processor identity

Required record `0x0902` version 2 stores the optional [CPU identity](HW_PROFILES.md#cpu)
including its processor type and OEM fields. Version 1 used an enum.
Slots containing version 1 must be recreated.

The [frozen v1 fixture](../crates/pocket-core/tests/fixtures/wince12-process-v1.bin)
checks this rejection. The [v2 fixture](../crates/pocket-core/tests/fixtures/wince12-process-v2.bin)
was derived once from v1 by changing only the version of record `0x0902`.
Both encode an absent identity as `00`. All other decompressed bytes are identical.

## Heap record compatibility

Record `0x0101` version 2 stores the original allocator layout followed by the
process-local private heap table, including the last issued handle, quotas
and live block sizes. Payload bytes remain in guest memory. Restore checks
ownership, non-overlap, quota totals and page charges before attaching RAM.
Version 1 loads with an empty private table. Existing allocations and the
legacy process handle keep their original meaning. Older builds that only
understand version 1 cannot open a newly written version 2 record.

## Permanent record registry

The source of truth is `KernelSnapshot` in
[`kernel_snapshot.rs`](../crates/pocket-kernel/src/kernel_snapshot.rs). Versions
below are the current writer versions. A scoped decoder can accept an older
payload version where implemented. **Optional** means the reader uses the
schema's explicit default when that record is absent; writers still capture it.
See [`snapshot_fields!`](../crates/pocket-snapshot/src/fields.rs) for flag handling.

| ID | Version | Presence | Domain | Field |
| --- | --- | --- | --- | --- |
| `0x0101` | 2 | Required | Memory | `heap` |
| `0x0102` | 1 | Required | Memory | `memory_profile` |
| `0x0201` | 8 | Required | Files and handles, including PAL1 subscriptions, buffered radio replies and independent SMS submission notices | `vfs` |
| `0x0202` | 1 | Required | Files and handles | `mappings` |
| `0x0203` | 1 | Required | Files and handles | `handles` |
| `0x0204` | 2 | Required | Files and handles | `find_handles` |
| `0x0205` | 1 | Required | Files and handles | `next_find_handle` |
| `0x0206` | 1 | Optional | Files and handles | `temporary_files` |
| `0x0207` | 1 | Optional | Files and handles | `file_metadata` |
| `0x0208` | 1 | Optional | Files and handles | `console_devices` |
| `0x0209` | 1 | Optional | Files and handles | `view_protections` |
| `0x020a` | 1 | Optional | Files and handles | `crt_stream_eof` |
| `0x0301` | 1 | Required | Process services | `registry` |
| `0x0302` | 1 | Required | Process services | `crypto` |
| `0x0303` | 1 | Required | Process services | `msxml` |
| `0x0304` | 1 | Required | Process services | `sdl` |
| `0x0305` | 1 | Required | Process services | `cedb` |
| `0x0306` | 2 | Required | Process services | `internet` |
| `0x0307` | 1 | Required | Process services | `zlib` |
| `0x0308` | 1 | Optional | Process services | `native_com` |
| `0x0309` | 1 | Optional | Process services | `com_streams` |
| `0x030a` | 1 | Optional | Process services | `com_bindings` |
| `0x030b` | 2 | Optional | Process services | `typed_cedb` |
| `0x030c` | 1 | Optional | Process services | `automation` |
| `0x030d` | 1 | Optional | Process services | `console` |
| `0x030e` | 1 | Optional | Process services | `device_settings` |
| `0x030f` | 1 | Optional | Process services | `ce_services` |
| `0x0310` | 1 | Optional | Process services | `ce_runtime` |
| `0x0311` | 1 | Optional | Process services | `ce_version` |
| `0x0312` | 1 | Optional | Process services | `shell_registration` |
| `0x0313` | 1 | Optional | Process services | `dialog_units` |
| `0x0314` | 1 | Optional | Process services | `system_sounds` |
| `0x0315` | 1 | Optional | Process services | `property_sheets` |
| `0x0316` | 1 | Optional | Process services | `com_errors` |
| `0x0317` | 2 | Optional | Process services | `internet_notifications` |
| `0x0318` | 2 | Optional | Process services | `automation_arrays` |
| `0x0324` | 1 | Optional | Process services | `ce_exception_handler` |
| `0x0319` | 1 | Optional | Process services | `ce_exception_filter` |
| `0x031a` | 1 | Optional | Process services | `ce_function_tables` |
| `0x031b` | 1 | Optional | Process services | `taskbar_notifications` |
| `0x031c` | 2 | Optional | Process services | `cedb_notifications` (reads version 1) |
| `0x0321` | 2 | Optional | Process services | `ce_legacy_notifications` |
| `0x0322` | 1 | Optional | Process services | `gprs_ras_entry` |
| `0x0323` | 1 | Optional | Process services | `internet_response_files` |
| `0x0401` | 1 | Required | Media | `audio` |
| `0x0402` | 1 | Required | Media | `gz_files` |
| `0x0501` | 2 | Required | Graphics | `gdi` |
| `0x0502` | 1 | Required | Graphics | `display` |
| `0x0503` | 1 | Required | Graphics | `fb_mapped` |
| `0x0504` | 1 | Required | Graphics | `guest_fb_pitch` |
| `0x0505` | 1 | Required | Graphics | `direct_fb_frames` |
| `0x0506` | 1 | Required | Graphics | `gapi_column_major` |
| `0x0507` | 1 | Required | Graphics | `gx_last_pushed_counter` |
| `0x0508` | 1 | Required | Graphics | `gx_draw_active` |
| `0x0509` | 1 | Required | Graphics | `gx_draw_thread` |
| `0x050a` | 1 | Required | Graphics | `gx_explicit_present` |
| `0x050b` | 1 | Required | Graphics | `gx_guest_signature` |
| `0x050c` | 1 | Required | Graphics | `gles_strings` |
| `0x050d` | 1 | Required | Graphics | `gapi_keys_queried` |
| `0x050e` | 1 | Required | Graphics | `gapi_action_key` |
| `0x050f` | 1 | Optional | Graphics | `shell_toolbars` |
| `0x0510` | 1 | Optional | Graphics | `font_sources` |
| `0x0511` | 1 | Optional | Graphics | `image_state` |
| `0x0512` | 1 | Optional | Graphics | `menu_drawing` |
| `0x0513` | 1 | Optional | Graphics | `resource_strings` |
| `0x0514` | 1 | Optional | Graphics | `gx_suspended` |
| `0x0515` | 1 | Optional | Graphics | `gx_input_open` |
| `0x0516` | 1 | Optional | Graphics | `all_keys` |
| `0x0517` | 1 | Optional | Graphics | `hardware_keyboard_disabled` |
| `0x0518` | 1 | Optional | Graphics | `main_panel_lock` |
| `0x0519` | 1 | Optional | Graphics | `pending_foreground_parent` |
| `0x0601` | 1 | Required | Scheduler and continuations | `schedule` |
| `0x0602` | 1 | Optional | Scheduler and continuations | `timed_send` |
| `0x0603` | 1 | Optional | Scheduler and continuations | `fibers` |
| `0x0604` | 1 | Optional | Scheduler and continuations | `nonvolatile_vfp` |
| `0x0701` | 1 | Required | Process and modules | `module_path` |
| `0x0702` | 1 | Required | Process and modules | `process_launch_enabled` |
| `0x0703` | 1 | Required | Process and modules | `family` |
| `0x0704` | 1 | Required | Process and modules | `command_line_cache` |
| `0x0705` | 1 | Required | Process and modules | `command_line` |
| `0x0706` | 1 | Required | Process and modules | `next_process_id` |
| `0x0707` | 1 | Required | Process and modules | `random_seed` |
| `0x0708` | 1 | Required | Process and modules | `resources` |
| `0x0709` | 1 | Required | Process and modules | `image_base` |
| `0x070a` | 1 | Required | Process and modules | `image_size` |
| `0x070b` | 1 | Required | Process and modules | `image_entry` |
| `0x070c` | 1 | Required | Process and modules | `dynamic_exports` |
| `0x070d` | 1 | Required | Process and modules | `image_imports` |
| `0x070e` | 1 | Required | Process and modules | `gles_local_ordinals` |
| `0x070f` | 1 | Required | Process and modules | `runtime_thunks` |
| `0x0710` | 1 | Required | Process and modules | `module_attach_frames` |
| `0x0711` | 1 | Required | Process and modules | `static_module_roots` |
| `0x0712` | 1 | Required | Process and modules | `dll_notification_frame` |
| `0x0713` | 1 | Required | Process and modules | `next_module_handle` |
| `0x0714` | 1 | Required | Process and modules | `modules` |
| `0x0715` | 1 | Required | Process and modules | `next_module_base` |
| `0x0716` | 1 | Required | Process and modules | `free_module_bases` |
| `0x0717` | 1 | Optional | Process and modules | `disabled_dll_thread_notifications` (empty when absent) |
| `0x0718` | 2 | Optional | Process and modules | `image_metadata` including PE high-resolution awareness |
| `0x0801` | 1 | Required | Windows and shell | `wnd_proc` |
| `0x0802` | 1 | Required | Windows and shell | `window_class_procs` |
| `0x0803` | 1 | Required | Windows and shell | `window_background` |
| `0x0804` | 1 | Required | Windows and shell | `window_background_erase_pending` |
| `0x0805` | 1 | Required | Windows and shell | `pending_create` |
| `0x0806` | 1 | Required | Windows and shell | `pending_startup` |
| `0x0807` | 1 | Required | Windows and shell | `window_procs` |
| `0x0808` | 1 | Required | Windows and shell | `window_userdata` |
| `0x0809` | 1 | Required | Windows and shell | `window_classes` |
| `0x080a` | 1 | Required | Windows and shell | `window_titles` |
| `0x080b` | 1 | Required | Windows and shell | `window_class_controls` |
| `0x080c` | 1 | Required | Windows and shell | `control_class_prototypes` |
| `0x080d` | 1 | Required | Windows and shell | `window_styles` |
| `0x080e` | 1 | Required | Windows and shell | `window_parents` |
| `0x080f` | 1 | Required | Windows and shell | `window_threads` |
| `0x0810` | 1 | Required | Windows and shell | `window_input_contexts` |
| `0x0811` | 1 | Required | Windows and shell | `window_rects` |
| `0x0812` | 1 | Required | Windows and shell | `window_dcs` |
| `0x0813` | 1 | Required | Windows and shell | `window_visibility` |
| `0x0814` | 1 | Required | Windows and shell | `window_user_data` |
| `0x0815` | 1 | Required | Windows and shell | `synthetic_create_sent` |
| `0x0816` | 1 | Required | Windows and shell | `synthetic_size_sent` |
| `0x0817` | 1 | Required | Windows and shell | `create_frame` |
| `0x0818` | 1 | Required | Windows and shell | `create_frame_hwnd` |
| `0x0819` | 1 | Required | Windows and shell | `create_frame_stack` |
| `0x081a` | 1 | Required | Windows and shell | `create_stage` |
| `0x081b` | 1 | Required | Windows and shell | `dialog_frame` |
| `0x081c` | 1 | Required | Windows and shell | `dialog_frame_hwnd` |
| `0x081d` | 1 | Required | Windows and shell | `active_window` |
| `0x081e` | 1 | Required | Windows and shell | `window_ids` |
| `0x081f` | 1 | Required | Windows and shell | `scroll_info` |
| `0x0820` | 1 | Required | Windows and shell | `window_extra` |
| `0x0821` | 1 | Required | Windows and shell | `dialog_default_frames` |
| `0x0822` | 1 | Required | Windows and shell | `dialog_frame_stack` |
| `0x0823` | 1 | Required | Windows and shell | `parked_dialog_callbacks` |
| `0x0824` | 1 | Required | Windows and shell | `window_destroy_frames` |
| `0x0825` | 1 | Required | Windows and shell | `control_notify_frames` |
| `0x0826` | 1 | Required | Windows and shell | `gesture_frames` |
| `0x0827` | 1 | Required | Windows and shell | `dialog_key_frames` |
| `0x0828` | 1 | Required | Windows and shell | `accelerator_frames` |
| `0x0829` | 1 | Required | Windows and shell | `shell_status` |
| `0x082a` | 1 | Required | Windows and shell | `status_bar` |
| `0x082b` | 1 | Required | Windows and shell | `controls` |
| `0x082c` | 1 | Required | Windows and shell | `modal` |
| `0x082d` | 1 | Required | Windows and shell | `shell_keyboard` |
| `0x082e` | 1 | Required | Windows and shell | `message_box_spins` |
| `0x082f` | 1 | Required | Windows and shell | `modal_dialog` |
| `0x0830` | 1 | Required | Windows and shell | `notification_icons` |
| `0x0831` | 1 | Required | Windows and shell | `menus` |
| `0x0832` | 1 | Required | Windows and shell | `menu_items` |
| `0x0833` | 1 | Required | Windows and shell | `window_menus` |
| `0x0834` | 1 | Required | Windows and shell | `next_menu_handle` |
| `0x0835` | 1 | Required | Windows and shell | `sub_menus` |
| `0x0836` | 4 | Optional | Windows and shell | `edit_controls` |
| `0x0837` | 1 | Optional | Windows and shell | `indeterminate_checks` |
| `0x0838` | 1 | Optional | Windows and shell | `window_create_scratch` |
| `0x0839` | 2 | Optional | Windows and shell | `clipboard` |
| `0x083a` | 1 | Optional | Windows and shell | `document_lists` |
| `0x083b` | 1 | Optional | Windows and shell | `window_aux` |
| `0x083c` | 1 | Optional | Windows and shell | `updown` |
| `0x083d` | 1 | Optional | Windows and shell | `updown_frames` |
| `0x083e` | 1 | Optional | Windows and shell | `common_controls` |
| `0x083f` | 1 | Optional | Windows and shell | `common_frames` |
| `0x0840` | 1 | Optional | Windows and shell | `carets` |
| `0x0841` | 1 | Optional | Windows and shell | `classic_windows` |
| `0x0842` | 1 | Optional | Windows and shell | `native_bars` |
| `0x0843` | 1 | Optional | Windows and shell | `shell_layouts` |
| `0x0844` | 1 | Optional | Windows and shell | `control_panel` |
| `0x0845` | 1 | Optional | Windows and shell | `sip_default_rect` |
| `0x0846` | 1 | Optional | Windows and shell | `list_states` |
| `0x0847` | 1 | Optional | Windows and shell | `list_callbacks` |
| `0x0848` | 2 | Optional | Windows and shell | `modal_interaction` |
| `0x0849` | 1 | Optional | Windows and shell | `bar_extensions` |
| `0x084a` | 1 | Optional | Windows and shell | `paint_regions` |
| `0x084b` | 1 | Optional | Windows and shell | `input_contexts` |
| `0x084c` | 1 | Optional | Windows and shell | `list_selections` |
| `0x084d` | 1 | Optional | Windows and shell | `command_bar_adornments` |
| `0x084e` | 1 | Optional | Windows and shell | `toolbar_labels` |
| `0x084f` | 1 | Optional | Windows and shell | `ime_compositions` |
| `0x0850` | 1 | Optional | Windows and shell | `window_regions` |
| `0x0851` | 1 | Optional | Windows and shell | `hotkeys` |
| `0x0852` | 1 | Optional | Windows and shell | `keyboard_hook` |
| `0x0853` | 1 | Optional | Windows and shell | `local_document` |
| `0x0854` | 1 | Optional | Windows and shell | `previous_window_adapters` |
| `0x0901` | 1 | Required | Devices and notifications | `serial` |
| `0x0902` | 2 | Required | Devices and notifications | `pocketpc_processor` |
| `0x0903` | 1 | Required | Devices and notifications | `legacy_winsock` |
| `0x0904` | 1 | Required | Devices and notifications | `winsock_last_errors` |
| `0x0905` | 1 | Required | Devices and notifications | `msg_queues` |
| `0x0906` | 1 | Required | Devices and notifications | `next_msg_queue_handle` |
| `0x0907` | 1 | Required | Devices and notifications | `registry_notifications` |
| `0x0908` | 1 | Required | Devices and notifications | `power_notifications` |
| `0x0909` | 1 | Required | Devices and notifications | `device_notification_queues` |
| `0x090a` | 1 | Required | Devices and notifications | `next_device_notification` |
| `0x090b` | 1 | Required | Devices and notifications | `battery_alerts` |
| `0x090c` | 1 | Optional | Devices and notifications | `ipv4` |
| `0x090d` | 1 | Optional | Devices and notifications | `msg_queue_links` |

### Pending foreground transfer

Optional record `0x0519` contains the launching parent's process ID while a
concurrent child awaits its first display. Device process IDs increase with
creation order. The parent ID must be nonzero and smaller than the child's
ID, even if the parent has since exited. After the first display or explicit
activation the value is `None`. Older checkpoints omit this record and keep
their saved foreground selection without a new automatic transfer.

The device archive retains the current foreground separately. The frontend
rebuilds its input ownership observation locally after restore.

### CE point-to-point message queues

Record `0x0905` keeps the original per-handle payload layout. Optional record
`0x090d` holds the creator PID and original handle, flags, alert prefix length,
peak depth and writer history. Both records retain version 1. Capture takes
the metadata from the same detached copy as the messages.

- Without `0x090d`, each endpoint receives its own process and handle identity.
  Matching names alone cannot establish that legacy queues were shared.
  A standalone `(0, 0)` identity receives the same treatment.
- A present link record must cover exactly the saved handles, including when
  the map is empty. Duplicate handles, partially zero identities and a next
  handle that could overwrite an existing one fail restoration.
- The alert prefix must fit the pending messages. The peak must cover the
  current depth and respect the guest and host limits. A saved writer requires
  writer history. Payload lengths and byte counts follow the
  [runtime limits](WINCE-RUNTIME.md#ce-point-to-point-message-queues).
- The creator may already have exited. All copies with the same identity
  must agree on name, limits, flags, ordered payloads, alerts, peak and writer
  history. The directory compares the whole incoming process before publishing
  its handles. Reader and writer counts come from the restored endpoints.

See the [queue codec and relinking checks](../crates/pocket-kernel/src/message_queue_snapshot.rs),
[archive tests](../crates/pocket-kernel/src/message_queue_snapshot_tests.rs)
and [two-process cold restore](../crates/pocket-core/src/snapshot.rs).

## Validation sources

Record framing, optional defaults and migration checks live in
[`pocket-snapshot::fields`](../crates/pocket-snapshot/src/fields.rs). Process
capture/restore checks live beside
[`KernelSnapshot`](../crates/pocket-kernel/src/kernel_snapshot.rs); full-session
checks live in [`pocket-core`](../crates/pocket-core/src/snapshot.rs). Follow the
[shared snapshot guide](SNAPSHOTS.md) for restore ownership and preflight rules,
and the [validation index](testing/README.md) for available dated evidence.

Record `0x0703` retains pending WinCE named-event notifications, including
the SmartAdds catalogue wake-up. Single-process saves preserve their deadlines
and event names. Scheduled executable launches use the coordinated device
checkpoint.

DLL thread-notification opt-outs are process-owned loader policy. Record `0x0717`
retains them independently of the module layout; absence preserves the previous
behavior of delivering thread callbacks to all native DLLs. An opted-out DLL still
receives process teardown. Unloading removes its opt-out before a module slot can
be reused. Desktop and Android use the same policy and checkpoint record.

WinINet record `0x0306` version 2 retains whether each connection was opened
with `INTERNET_FLAG_SECURE`. New requests inherit that flag from the connection.
Version 1 connections restore without a connection-level secure flag.
Previously saved requests retain their own security settings.
[Transport restore behavior](SNAPSHOTS.md#handle-coverage)

### GTShell radio and data

The PAL1 record stores guest device handles, pending results and the guest's
power transition. Version 6 adds pending simulated phone number replies and
continues to read earlier VFS records. Flight Mode is part of the guest registry
snapshot. The simulated radio identifiers and HTTP origin come from the current
launch settings. An already buffered reply retains its value from capture.
Restoring an HTTP handle reopens its host session and uses its saved response
buffer. A restored request does not submit a second HTTP call.

Capture is blocked while an outbound SMS awaits consent or a modem result.
Restore never recreates consent or submits an SMS from the snapshot. Version 7
can restore a PAL1 submission notification after the host has finished sending.
Native-DAL snapshots from before the host SMS bridge recover the main
executable's `SmsSend` thunk for subsequent calls. Snapshots made against
the older emulated DAL remain incompatible with the native firmware DLL.

Typed CEDB record `0x030b` version 2 saves pending database enumerations.
Version 1 is rejected. Create a fresh snapshot if your slot contains it.

Contacts and message files live in the profile's writable data. A snapshot
with an open Contacts Database cursor carries the database contents needed
by that cursor, so loading it can bring back the contact list from the time of
capture. A closed persistent contacts store uses the files in the current
profile. To keep newly imported contacts when resuming later, capture a
new snapshot after syncing those contacts with ActSync.

## Window layout, control and paint records

Record `0x083b` owns window properties, unfinished HDWP batches and deferred
layout callbacks. Property values are borrowed. The heap and ARM records hold
system-owned 28-byte WINDOWPOS blocks, and the scheduler retains callback
registers. Restore checks window/thread owners, sibling grouping, limits and
matching synchronous continuations. A block can have only one owner across
clipboard and layout state. Restore resumes the pending stage after any committed
geometry and completed notifications.

Records `0x083c`–`0x083f` hold numeric, tree and header state and their callbacks.
Numeric packets use 52 bytes and tree/header packets use 104 bytes. Restore checks
live thread and heap owners, operation quotas, tree reachability, label bounds
and header permutations. A packet stays valid when a parent callback destroys
its control. Detached delete notifications retain needed item data. See
[callback cleanup](WINCE-CONTROLS.md#callbacks-and-snapshots).

The GDI and USER records preserve pending client invalidations, the message
identity of suspended dispatch callbacks and the BeginPaint erase rectangle.
Host-only BeginPaint/EndPaint pacing anchors reset on restore, including direct
in-memory restore. A restored partial paint can finish before its next pacing
check. Guest pixels, invalid regions and callback continuations remain saved.

Records `0x0840`–`0x0843` retain caret masks and blink phase, classic z-order,
restoration/non-client state, native bars and bound shell layouts. Caret clocks
and compositor stamps rebase on restore. Focus uses the existing WinCE callback
records. Window backings remain GDI resources, with their owners and quotas
validated before reconstruction.

## Native COM and synchronous sends

The independent process-service records retain native server pins, reference
leases, memory-stream backings and binding contexts. Continuation register/frame
bytes remain in the shared guest WinCE frames and existing scheduler records.
Timed sends refer to the scheduler's guest-clock deadlines and NotifyMessageFrame;
there are no persisted host Instants or duplicated register stacks. Restore checks
cross-record owners before mutation. See [WinCE image runtime](WINCE-RUNTIME.md#com-automation-and-local-documents)
for resource ownership, cancellation and explicit API limits.

CE metadata, databases, console descriptions and applet state use independent
extensions. See [VFS and stores](WINCE-RUNTIME.md#vfs-and-stores) for their
resource owners.

### Image fonts and shell registration

Record `0x0510` carries bounded, deduplicated font source bytes, installation
registrations keyed by normalized guest paths and selected GDI font ownership.
It includes a removed font still selected by a live object. Restore validates source extents, collection faces,
handles and LOGFONT matching before publishing the rebuilt GDI state. Host font
pointers and image-file reads are not part of the archive. Record `0x0312` holds
registered desktop/taskbar HWNDs and startup signals; every referenced window is
validated and ordinary window destruction removes its registration. Record `0x0311`
retains the explicit CE version; capture and restore check it against the API-set
signature width, and restore rejects a differently configured CE profile.
API-set names retain their four-byte representation, including zero padding
after a short name such as `AFD`.

The schema macro rejects duplicate/zero IDs and zero versions at compilation;
the streaming reader retains its independent validation of imported records.

### Dialog metrics, image lists and row state

Record `0x0313` retains the creation-font dialog units used by `MapDialogRect`.
Record `0x0846` retains list-view row flags, including overlay indices. Capture
and restore share the owner and extent checks; absent records mean no custom
metrics or row flags. These extensions do not change the existing control payload.

Record `0x0511` retains image-list overlay slots and active drag metadata. Image
pixels remain owned once by the existing GDI record: an active drag owns one
temporary image list, and its borrowed `GetDragImage` handle allocates nothing.
Ending the drag, destroying that list or retiring its window releases this owner.
Capture and restore validate image planes, slot indices, resource namespaces and
live window references. The presentation image is derived; it is not another
snapshot backing store. Neither presentation nor capture modifies guest pixels.

### Native menu drawing, lists and resource strings

Record `0x0512` retains measured popup rows, cascade paint metadata and pending
initialize/measure/draw callbacks. Bitmap pixels and memory DCs remain in `0x0501`;
the shared guest callback frame owns scratch memory. Restore checks live owners,
canonical continuation keys, heap extents, saved DC levels and a shared 4 Mi-pixel
paint quota before mutating the destination. Closing a menu releases its DCs and
bitmaps; exception and thread retirement reclaim abandoned paints.

Client and non-client window backing DCs and bitmaps have unique owners. Restore
rejects duplicate owners, guest DIB storage masquerading as a window backing, and
foreign current or saved DC selections of these bitmaps. This validation uses the
existing GDI and window records; it adds no payload or format version.

Record `0x0513` records borrowed, NUL-terminated copies for length-prefixed image
strings. It validates image/module provenance, unique heap owners and an 8 MiB
aggregate quota. DLL unload frees its copies. The existing heap and ARM memory
records own their bytes; no host pointer or second string payload is serialized.

Record `0x0847` retains native list callback flags, explicitly cached subitems,
in-flight display columns and file-dialog filter/image-list ownership. It validates
row extents, continuation storage and resource owners against the ordinary control
and GDI records. Record `0x0848` holds the modal input owner, caption drag and
close-button state. Record `0x0836` tracks the list item being edited.
Directory watches and pending changes belong to device record `0x0321`.

Record `0x0314` holds synchronous PlaySound continuations and stream generations.
PCM data and playback cursors stay in the shared audio record. Waiting, stopping,
nonlocal returns and thread retirement use guest thread ownership; stopping a
system clip does not flush a game's waveOut stream.

List-view double-tap timing is derived from the mounted device registry. The preceding
host click and its wall-clock timestamp are transient and are omitted from both
in-memory captures and the control record; restoring never completes a gesture
that started before the snapshot. GUI-thread retirement removes its windows and
pending drawing owners before they can become stale snapshot references.

The shared process-version lookup table is rebuilt from each restored process's
`image_metadata` record (`0x0718`) when it joins the device domain. It is not a
second serialized copy. Exiting a process removes its published version.

The dispatcher's per-turn progress guard is transient host scheduling policy,
not an additional saved thread record. CPU registers and guest waits remain in
their existing records; frontend work does not consume guest scheduling quanta.

### Property sheets and window enabling

Record `0x0315` owns copied property-page descriptors, generated sheet templates,
page/window associations, selected pages, dirty state and wizard buttons. Restore
validates allocation extents, quotas, live windows/threads and reciprocal page
ownership before publication. Page dialogs, controls and GDI resources remain in
the existing window records; native callbacks and notification scratch blocks use
the shared guest callback frames. A modal root allocation survives window
retirement until its original caller returns. Modeless roots transfer ownership
to the created window and end with normal destruction.

Cross-thread `EnableWindow` uses the existing synchronous-send record `0x0602`
with an enable operation. The owning thread performs focus/capture cancellation
and notifications; the sender receives the result through the same bounded wait,
reply and thread-cancellation machinery as synchronous sends. No host closure is
stored in the snapshot.

Record `0x0849` stores borrowed rebar image-list identities and copied CE toolbar
help strings. The image pixels remain in GDI records. Restoring validates control
owners and bounded text before publishing the metadata. These additions do not
change the existing controls, native-bars or shell-toolbar record schemas.
Pressed toolbar state and capture are cleared when foreground input is reset.

### Automation errors and media notifications

Record `0x0316` owns ICreateErrorInfo/IErrorInfo heads, their shared references,
bounded GUID/string/help metadata and per-thread transferred error references.
Restoration checks live threads, reference counts, allocation sizes and exclusive
ownership against streams, binding contexts, callback frames, descriptors and
USER buffers. Native AddRef/Release still use record `0x0308` continuations;
there is no second callback stack. An active Invoke retains its native arguments
and temporary retval in that same frame, including after TypeInfo destruction.

Session section `SECTION_REQUIRED | 10`, version 1, stores pending scalar
DirectShow notifications only when nonempty. It is separate from the existing
media graph schema. The section validates graph identities, event codes and
queue quotas against the saved graphs before any WinCE state is restored.
Graph-owned filter enumerators keep their
cursors in guest memory and their object/vtable allocations in the existing
media object map. Unsupported pointer-owning events are never serialized as
untracked addresses.

Session section `SECTION_REQUIRED | 11`, version 1, stores non-default DirectShow
stereo balance by graph identity. It leaves the existing media graph schema and
volume field unchanged. An absent section means centered balance. Values outside
-10000 to 10000, unknown graph IDs and more than 256 entries are rejected before
WinCE restoration. Restored controls feed the same mixer as live IBasicAudio
calls; no decoder thread, PCM copy or second audio engine is serialized here.

Record `0x0317` stores WinINet completion ownership, context and callback
metadata separately from the Internet handles. Version 2 distinguishes a
pending send from a pending read readiness notification. Version 1 restores its
pending send flag as before. Restoration checks owner threads and request and
transfer identity. A notification never replays a request.

Record `0x0322` stores the logical GPRS dial-up entry name. The connection
continues to use the launch's native HTTP provider. A missing record defaults
to no RAS entry. The metadata is restored through the existing Internet
checkpoint, which retains the received response data and logical connection.

Record `0x0323` associates WinINet responses with guest temporary files and
holds their lock tokens across request closure. The VFS records carry the
file contents. An older snapshot without this record restores without
response files or locks.

Record `0x0318` tracks guest SAFEARRAY allocation owners and their dimensions,
element type and count. The descriptor, lock count, data and strings use the
existing heap and CPU memory records. The version 1 reader restores each
historical vector with one dimension. A missing record defaults to an empty
array map. Restore validates each array's backing allocation and rejects
conflicting ownership with Automation metadata and other COM allocations.

Record `0x0209` stores per-page overrides for mapped views. Missing records
leave each view at its original protection. Restore checks all ranges,
backing rights and overrides before mapping any view. Adjacent pages with
the same override can be restored together within one view. Only legacy
ARM/Thumb CE images can restore a full-access view with implicit execute
permission. A read-only alias never inherits another view's write access.

Record `0x0324` stores the ARM/Thumb routine registered by
`SetExceptionHandler` for this guest process. It defaults to zero on older
snapshots. The WinCE callback frame holds the pending disposition and
guest exception data. The target is checked again before each call.
An active handler retains its original target across re-registration. A
nested fault can reach a distinct filter on the same thread. Older frames
without a saved target skip this fallback while the handler is active.

Record `0x0319` stores the registered process exception-filter address,
including the ARM/Thumb state bit. Older snapshots default to no registered
filter. In-flight filters use the existing thread callback records.

Record `0x031a` stores mapped legacy CE ARM function table ranges by image
base. Restore validates each range against the executable or DLL that owns
it. Older records default to an empty table index. A frame search, unwind,
or language handler suspended at a checkpoint uses the saved WinCE
callback frame and its owned guest allocation. The snapshot contains the
data needed to resume the pending phase without restarting guest callbacks.

Records `0x084a` and `0x084b` retain USER-owned paint regions and explicit logical
input contexts. Region handles must exist in the restored GDI table and have
unique owners; context tokens have bounded identity and a live owner thread.
Window/thread retirement releases these resources through shared USER cleanup.
Native document adapters keep their state in guest heap objects and existing COM
continuations, requiring no parallel host-object snapshot registry.
The document site's command interface initializes in its existing guest
allocation and reuses the saved slot thunks. The repaint requested at MSHTML
parse completion follows the existing USER paint queue across capture and restore.

Record `0x084c` keeps list-view selected rows, independent keyboard focus and the
range anchor. Owner, extent and single-selection style checks apply at capture
and restore. Missing records retain the historical single-selection payload.
Marquee strokes and pointer samples are transient and are cancelled on restore.
