# WinCE common controls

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
fail explicitly instead of returning successful no-ops. This is not a separate
classic-desktop window manager or a replacement for existing ListView/Tab code.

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
