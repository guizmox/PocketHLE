# WinCE windows and common controls

Built-in controls are process-owned kernel objects. Desktop and Android use the
same class lookup, input handling, renderer and `coredll` procedures. A built-in
child does not inherit its parent's window procedure. A guest subclass keeps its
own procedure and can call the original system procedure normally.

## Numeric controls

`msctls_updown32` supports signed 16/32-bit ranges and positions, descending ranges,
wrapping, decimal/hexadecimal display, a single immediate increment, and an EDIT
buddy. `UDS_AUTOBUDDY` selects the preceding EDIT sibling. Alignment uses the
existing SetWindowPos geometry/DC path. `UDS_ARROWKEYS` intercepts Up/Down in the
buddy; Left/Right remain EDIT caret commands.

A step sends `UDN_DELTAPOS` before changing the position. The parent can veto it
or change `iDelta`. Buddy text goes through real `WM_SETTEXT`, including a native
EDIT subclass and the existing `EN_UPDATE`/`EN_CHANGE` callbacks. Successful steps
queue the normal scroll notifications. Queue exhaustion sets an error; it never
overflows the bounded message queue. Timed/multiple acceleration entries fail
with `ERROR_NOT_SUPPORTED`; the control does not pretend to run a hold timer.

## Trees and headers

`SysTreeView32` owns its item hierarchy, copied labels, application `lParam` values,
selection, expansion and viewport. It supports ANSI/Unicode insertion and item
access, deletion, relationships, hit tests, sorting, visibility, colours, indentation,
row height and borrowed normal/state image lists. Pointer and keyboard requests
send synchronous selection/expansion notifications before and after the change.
The parent may veto the first notification. Deletion sends `TVN_DELETEITEM` for
each removed node, including when DestroyWindow retires the tree. Item data is
borrowed: the emulator never treats a guest `lParam` as an allocation to free.

`SysHeader32` owns copied labels, widths, formats, item data and display order.
It supports item queries/updates, hit tests, rectangles, layout and order arrays.
Text alignment and image-list images use the existing font/image renderer. A
click notification uses `NMHEADER` and requires release over the pressed item.
Image lists remain owned by GDI/the application; destroying a control does not
implicitly delete them.

Both controls limit item counts to 4096 and total label storage to 4 MiB each.
Guest structures, extension fields and output buffers are checked before use.
ANSI labels use the existing Windows-1252 codec. Callback-provided labels/images,
owner-drawn/bitmap header items, tree overlays, label editing, drag tracking and
collapse-reset and TreeView custom-draw notifications are not implemented.
Unsupported common-control messages/features
fail explicitly instead of returning successful no-ops. Existing ListView, Tab and dialog services remain shared; these classes do not
install a second control registry.

## Callbacks and snapshots

Notifications retain system-owned guest packets until the callback chain returns.
Allocator and clipboard APIs cannot steal these packets. Destruction during a
callback leaves its packet valid until return; thread/process retirement and
nonlocal exception unwind release abandoned packets. Nested calls and different
threads match continuations by thread, thunk and stack pointer.

[WinCE snapshot records](SNAPSHOT-WINCE-FORMAT.md) store numeric values, tree/header
state and pending callbacks independently of ordinary control metadata. Heap/ARM
records retain packet allocations and bytes. Restore validates ownership, bounded
hierarchies, order permutations and paired layout continuations. It resumes the
saved callback stage without repeating a committed position or selection change.
The same codecs serve both frontends and coordinated child-process snapshots.

References: [CE5 UDN_DELTAPOS](https://learn.microsoft.com/en-us/previous-versions/windows/embedded/ms914080(v=msdn.10)),
[CE5 tree selection](https://learn.microsoft.com/en-us/previous-versions/windows/embedded/ms914058(v=msdn.10)),
[tree deletion](https://learn.microsoft.com/en-us/windows/win32/controls/tvm-deleteitem),
[header clicks](https://learn.microsoft.com/en-us/windows/win32/controls/hdn-itemclick).

## Focus and native carets

Public `SetFocus` sends synchronous `WM_KILLFOCUS` and `WM_SETFOCUS` through the
existing WinCE guest continuation service. It returns the previous HWND, skips a
stale target when a callback changes focus again, and rejects cross-thread focus.
Existing internal focus transitions keep their own notification sequences.
Continuation frames use normal guest heap/export roots and the existing unwind
and snapshot machinery.

Native `CreateCaret`/`DestroyCaret`, balanced Show/Hide calls, position and blink
APIs maintain one caret per thread. Bitmap carets copy their XOR mask, so deleting
the source HBITMAP is safe. Window/thread/process teardown retires the caret.
Bitmap area is limited to 1 Mi pixels per caret and 8 Mi pixels per process, with
256 thread carets. Saved blink phase resumes against a new host clock.

Carets are clipped presentation overlays. Their blink never changes game pixels
or advances the guest FPS/IPS counters. Desktop, Android JNI and the CLI display
adapter use the same presentation invalidation service.

## Classic CE window presentation

`KernelState::set_classic_windows` selects classic non-client geometry and
composition for an embedding profile. Existing PocketPC/Gizmondo games keep their
current geometry and presentation by default. This backend switch does not add a
new game option; frontend profile selection is a separate integration step.

The classic path shares native window rectangles, styles, procedures and GDI
backings. Caption/frame/menu/client-edge metrics drive client queries, coordinate
conversion, hit testing and rendering. Caption buttons, move/resize and system
menu requests go through normal window messages. Bounded z-order, restoration
rectangles and non-client input state belong to the process.

The compositor borrows backing pixels and uses bounded visible work buffers
(16 Mi pixels per composition, 64 levels of nesting). It renders on a presentation
copy, preserving the game framebuffer and ordinary GPU handoff policy. Classic
metadata and GDI revisions invalidate presentation without scanning texture or
framebuffer pixels; metadata polling is capped at one pass per 16 ms. Completed
GDI writes count as frames; caret animation and repeated presentations do not.

A native window DC owns its backing bitmap. Application bitmap replacement,
DeleteDC and DeleteObject cannot steal it. `ReleaseDC` transfers explicit writes
in the client region into the existing client backing and releases that part of
the window-DC paint mask. Window teardown releases the owned DC/bitmap together. Foreground/input reset
cancels caption drags and held Close adornments, including after snapshot restore.

## Command, rebar and status bars

`CommandBar_*` and `CommandBands_*` share toolbar resource loading, menu parsing,
font/image rendering and popup input. Resource-loaded toolbar strips remain owned
by the toolbar; application-supplied HBITMAPs and child HWNDs remain borrowed.
Native window menus use presentation-only shell bar IDs, never guest HWNDs or a
second window procedure. Bound bar coordinates follow their real client geometry.
Close adornments dispatch `WM_CLOSE` to the owning application. Adding a menu
projection over an already populated plain toolbar fails explicitly; it never
discards the existing buttons, bitmap ownership or child controls.

`ReBarWindow32` stores bounded, copied band labels and scalar `REBARBANDINFO`
fields. Child layout supports row wrapping, hidden bands and child minimum sizes;
height changes use the existing checkpointable notification packet service.
Deleting a band does not destroy its child. A failed layout restores the previous
band state and retires newly created command bars. Limits are 256 bands per rebar
and 4096 UTF-16 units per label. Unsupported band images, background bitmaps,
chevrons and variable-height styles fail explicitly.

`msctls_statusbar32` has independent client geometry, Unicode/ANSI part text,
part edges, simple mode, borders and background colour. Unsupported owner-drawn
text flags fail instead of treating application data as a string. The existing
PocketPC singleton status-bar path is retained for its legacy callers.

Optional WinCE records `0x0840`–`0x0843` store caret state, classic window state,
native bars and shell layouts independently. Existing GDI/control envelopes stay
unchanged. Restore checks window/thread owners, bitmap ownership and bar layout
references before accepting the checkpoint.

References: [CE5 CreateCaret](https://learn.microsoft.com/en-us/previous-versions/windows/embedded/ms908164(v=msdn.10)),
[CE5 SetFocus](https://learn.microsoft.com/en-us/previous-versions/windows/embedded/ms940023(v=msdn.10)),
[CE5 CommandBar_AddBitmap](https://learn.microsoft.com/en-us/previous-versions/windows/embedded/ms908128(v=msdn.10)),
[CE5 REBARBANDINFO](https://learn.microsoft.com/en-us/previous-versions/windows/embedded/aa453639(v=msdn.10)).
