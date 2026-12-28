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

## Window properties and deferred layout

The process-owned `window_aux` service copies UTF-16 property names or keeps atom
identifiers. Property values are borrowed. Destroying a window removes its
properties while leaving the values with their original owners.

The Begin/Defer/EndDeferWindowPos APIs share the SetWindowPos geometry, DC resize
and repaint path. They commit the requested geometry before synchronous
same-thread WM_SIZE and WM_WINDOWPOSCHANGED callbacks. The shared `ce_notify`
continuation retains bounded HDWP scratch across nesting, scheduling and capture.
USER owns those blocks through completion, cancellation, window destruction,
thread exit or unwind. Allocator and clipboard operations reject USER-owned
blocks. Deferred cross-thread layouts and asynchronous positioning fail before
committing any geometry. See [layout record ownership](SNAPSHOT-WINCE-FORMAT.md#window-layout-control-and-paint-records).

## List-view editing and sorting

With `LVS_EDITLABELS`, `LVM_EDITLABELW` creates a child edit control. The
parent can veto editing or reject the new label through `WM_NOTIFY`. Enter
or loss of focus submits the text. Escape cancels. The parent handles any file rename.

`LVM_SORTITEMS` calls the guest comparator with each pair of item data values
and the supplied sort parameter. Selection and subitems follow their rows.

## List-view painting and scrollbars

Display-info and item custom-draw notifications run for items intersecting
the viewport. Scrolling schedules the normal control paint, which requests
data for newly visible rows. The last visible row may be partially clipped.
The compositor draws the scrollbar after the native client bitmap. The
offset belongs to the control, while drag capture is transient. Classic CE
reserves the registered taskbar's screen edge when reporting the work area.
Device images use the guest shell's taskbar. The synthetic PocketPC navigation
strip is enabled only for standalone applications that use the PocketPC policy.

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

Classic CE can deliver input to the owning thread ahead of a repaint at the
head of its posted queue. Other messages at the head of the queue retain
their priority. Input for a running window does not by itself cause its
owner to yield. Window timers coalesce missed ticks and keep their original
cadence.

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

Classic menu bars, dropdowns and context menus use the shared COLOR_MENU gray,
matching COLOR_BTNFACE toolbars. Active native captions use the same dark blue
and white text as Start > Run (COLOR_ACTIVECAPTION / COLOR_CAPTIONTEXT).
Inactive captions retain gray with black text. Window clients, selection text
and 3D highlights keep their separate colors; explicit application backgrounds
remain honored.

Button controls use the shared DrawFrameControl glyphs: BS_RADIOBUTTON and
BS_AUTORADIOBUTTON are round; actual checkboxes remain square. Checked, pushed,
disabled and indeterminate states use the same shared glyph path. Activating an
BS_AUTORADIOBUTTON selects it and clears radio buttons in its WS_GROUP sibling
group, for both pointer and keyboard input; activating it again keeps it checked.
Group boundaries are window order and parent, never numeric control IDs. Manual
radio buttons and checkboxes keep their application-owned state. Snapshots retain
the existing control state representation. Dropdown combo GetWindowRect excludes the popup's reserved
height; CBS_SIMPLE retains its full rectangle, since its list is always visible.
The requested dropdown height is retained for popup layout.

Standalone PocketPC/WinMobile dialogs requesting `System` use the emulated
system grid (7 × 14) and Tahoma for text. Actual ROM metrics may vary. Empty margins
can be clipped without scaling the controls. Named fonts retain their own metrics.

A live template-dialog panel takes precedence over the legacy implicit canvas
handle. Client-origin queries and backing-layer composition both use its actual
position, border and caption, including after a move. A panel-only window does
not require a native rectangle entry. This prevents SimCity's power-plant Info
text from appearing at the screen origin instead of inside its centered dialog;
the rule applies to every template dialog and preserves the unbound canvas path.

Native children inside DialogBoxIndirectParam use the same pointer recipient,
capture, client coordinates and keyboard focus rules as ordinary message pumps,
restricted to that modal tree. Their messages use the existing native callback
and teardown paths; the disabled owner receives no input. This includes the
native RichEdit Symbol grid. HLE buttons and modal Enter/Escape defaults retain
their existing dialog handling.

GetKeyState and GetAsyncKeyState return signed SHORT values, sign-extended in
the result register. Native RichEdit uses a signed comparison to keep mouse
capture during text selection. Existing low-bit history and device key mapping
policies are unchanged. Toolbar TBSTYLE_CHECKGROUP buttons share one exclusive
checked state across adjacent group members; separators/non-group buttons bound
the group, while hidden/disabled members remain members. Pointer activation and
TB_CHECKBUTTON use the same group service, including shell toolbar projections.

Editable combos expose their edit child through `GetDlgItem` (1001). Its bounds
follow the combo when the parent or a rebar resizes it.
Combo focus changes send CBN_SETFOCUS/CBN_KILLFOCUS, and explicit item acceptance
sends CBN_SELENDOK followed by selection-change and dropdown-close notifications.
Programmatic CB_SETCURSEL does not notify. Followups stay addressed to the sender
until dequeue, so teardown cancels them; the continuation queue does not grow
per step. Native WordPad uses the focus notifications to own its temporary text
buffer and acceptance to apply font/size to the selected document text.

Desktop secondary-button input retains native WM_RBUTTONDOWN/WM_RBUTTONUP
semantics, button masks, client coordinates and process ownership. On CE 4.20+
DefWindowProc converts an unhandled right-button release to WM_CONTEXTMENU in
screen coordinates and forwards unhandled child context messages to the parent.
HLE list views select on right-button down without arming a left click. Their
synchronous NM_RCLICK uses a shared callback-owned NMITEMACTIVATE; a nonzero
parent result suppresses default context handling. A retired sender cannot
receive the fallback. No application names or executable addresses select this
behavior. TrackPopupMenu accepts secondary selection when TPM_RIGHTBUTTON is set.
Native client windows registered with CS_DBLCLKS receive WM_LBUTTONDBLCLK in
place of the second left-button press after a matching release. The detector
uses the guest's configured double-click time and the system click rectangle
for mouse and stylus input. HLE list views retain their NM_DBLCLK notification.
Native click history is cleared on foreground reset and snapshot restore.

CE STRINGTABLE resources can include a counted NUL. Property-sheet captions
stop at that terminator, using the common bounded string-table reader. Generated
dialog templates emit exactly one terminator per string so font/item fields stay
aligned. Property sheets request DS_CENTER for modal and modeless roots; ordinary
modeless templates retain their authored positions unless they request DS_CENTER.
Tab changing/changed notifications validate the old page before activating the
new one, through the existing callback, ownership and teardown path.
The shared tab renderer uses a beveled strip with a continuous edge between
the selected tab and the page. It uses the control font, keeps keyboard focus
visible and leaves the application-owned page interior intact. Painting and
hit testing use the same item rectangles in top and bottom layouts.

SetWindowPos updates the native bottom-to-top order as well as HLE siblings,
including TOPMOST/NOTOPMOST, BOTTOM and relative placement. WS_EX_TOPMOST is
retained in existing window styles and follows native popup ownership. The CE
process compositor honors that flag; registered taskbars are not forcibly pinned
when the shell turns Always on Top off.

GetWindow walks top-level windows in the stored z-order, including hidden and
owned popups; WS_CHILD sibling walks retain their parent scope. CE6 Explorer's
Help command needs this to find the next visible window behind the taskbar.
PostMessage(NULL, ...) goes to the calling thread queue, including WM_NULL used
by Explorer to wake its modeless property-sheet loop after Cancel.

Dynamic HWND liveness comes from the registered window, control or dialog, not
membership in the allocator's address range. Existing finite legacy system
aliases remain modeled. GetMessage rejects a retired non-NULL filter before
consuming a message or parking. It sets error 1400 and leaves MSG untouched.
The reported OS determines the result, −1 before CE 4 and FALSE from CE 4 onward. Completed
failed calls retire their wait deadline through the existing clock registry. A
worker's normal exit then signals its thread object through ordinary teardown.
Destroying a window leaves the thread's quit state unchanged.

DestroyWindow removes its destruction tree from shared visibility before native
WM_DESTROY/WM_NCDESTROY callbacks run. HWND metadata and resources remain available
until the existing ordered teardown completes; the compositor and controls no
longer present partially dismantled children. Exceptional unwinding uses the same
checkpointed destruction frames and metadata retirement.

Dropdown rows are popup surfaces independent of the closed combo's HWND/client
rectangle. Classic composition reuses the list-row renderer on the presentation
copy after ordinary windows; the shared CE desktop publishes their actual popup
bounds as overlay layers. Neither toolbar clipping nor a sibling native editor
can erase them. Closing/dismissing restores underlying presentation pixels without
writing popup pixels into the guest framebuffer. An outside pointer press closes
the old list while normal input routing continues; foreground/input reset clears
open dropdowns without changing their selected value. No extra guest handle or
snapshot record is allocated for this presentation overlay.

## Command, rebar and status bars

Rebar rows give unused width to their last resizable band, keeping fixed trailing
bands at their declared width. Layout uses copied minimum/requested band widths,
not the width previously assigned to a child by layout itself. Adopting a child
from another parent raises it through the common sibling-order operation; the
new container cannot subsequently paint over its adopted combo or steal its hit.
Window/client measurements share the combo window-height rule, including the
implicit CE type, while an explicit CBS_SIMPLE retains its full rectangle.


`CommandBar_*` and `CommandBands_*` share toolbar resource loading, menu parsing,
font/image rendering and popup input. Resource-loaded toolbar strips remain owned
by the toolbar; application-supplied HBITMAPs and child HWNDs remain borrowed.
Native window menus use presentation-only shell bar IDs, never guest HWNDs or a
second window procedure. Bound bar coordinates follow their real client geometry.
The screen-relative menu bar created by `SHCreateMenuBar` is painted with the
other windows, including when its menus are closed. Toolbar row breaks from
`TBSTATE_WRAP` drive painting, hit testing and `TB_GETITEMRECT`.
Close dispatches WM_CLOSE to the owner. The optional OK and Help adornments
dispatch their command IDs from the same right-aligned command bar. A menu inserted
into a populated command bar occupies a child slot, preserving its buttons and
borrowed bitmaps. Explicit widths from `TB_SETBUTTONINFOW` participate in toolbar
layout, drawing and hit testing.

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

Caret state, classic windows, native bars and shell layouts use optional
snapshot records. Command-bar adornments and copied toolbar labels use records
`0x084d` and `0x084e`. Restore validates window/thread and bitmap ownership,
bar references, the pressed adornment and label ownership before using the
checkpoint. See the [record registry](SNAPSHOT-WINCE-FORMAT.md#permanent-record-registry).

References: [CE5 CreateCaret](https://learn.microsoft.com/en-us/previous-versions/windows/embedded/ms908164(v=msdn.10)),
[CE5 SetFocus](https://learn.microsoft.com/en-us/previous-versions/windows/embedded/ms940023(v=msdn.10)),
[CE5 CommandBar_AddBitmap](https://learn.microsoft.com/en-us/previous-versions/windows/embedded/ms908128(v=msdn.10)),
[CE5 REBARBANDINFO](https://learn.microsoft.com/en-us/previous-versions/windows/embedded/aa453639(v=msdn.10)).

## Font family identity and missing glyphs

Virtual family enumeration, rendering and GetTextFace use the same family map.
GetObject retains the original LOGFONT request; selected VFS font resources retain
their identity after registration removal and checkpoint restore. Native document
formatting can therefore still request a family absent from the image.

Text layout uses embedded GNU Unifont 16.0.04 only for glyphs absent from the
selected face, including non-ASCII stock text. It reuses the outline rasterizer,
clipping and UTF-16 spacing path. Existing ASCII stock metrics/pixels are retained.
The immutable fallback has no guest handles, host font-directory dependency or
snapshot fields. Font data and SIL OFL license are in kernel assets/fonts.
This adds glyph coverage, not complex-script shaping or pixel-exact CE metrics.

List views share multi-selection state across rendering, custom-draw flags,
LVM_GETITEMSTATE/SETITEMSTATE, GETNEXTITEM, GETSELECTEDCOUNT and selection marks.
LVS_SINGLESEL retains one selected row. Plain pointer selection replaces the set;
Ctrl toggles, Shift extends from the range anchor, and a drag from empty client
space selects intersected items in either direction. Ctrl-drag toggles against
the stroke's initial set; Shift-drag adds. Empty clicks clear selection without
inventing an item activation. Right-clicking an already selected row preserves
the selection. Focus can remain on a deselected item. Arrow keys, Space and Ctrl+A
reuse this state; Escape cancels an active marquee. Capture loss, hidden controls,
teardown and input restoration retire the transient stroke.

The marquee is clipped and drawn only on the presentation copy, after native
list backing pixels, using bounded perimeter work. Value-only item-change records
are coalesced per row while the guest catches up; each dispatched LVN_ITEMCHANGED
uses its own shared guest callback frame with real old/new selection/focus bits.
Deleted rows and retired senders cannot target a replacement row/window. The
optional list-selection snapshot record preserves selection independently of the
original control payload. Automatic scrolling at a marquee's edge is not added.

Classic CE control repaint uses the existing presentation compositor instead of
painting a second copy into guest screen pixels. Dismissing a common file or
modal dialog consequently reveals the original windows instead of retaining the
closed dialog in the framebuffer. Pocket PC's established direct-control paint
path remains in use.

Native modal dialog procedures receive pointer messages for their client
background as well as native child controls. Non-notifying static decorations
forward that hit to their parent; they do not swallow the dialog's input.
Caption input and root Enter/Escape handling retain the existing dialog-manager
path. Captured custom children still receive their own coordinates and releases.

GDI font cells round ascent and descent independently before summing their
integer height. Dialog units, TEXTMETRIC and text baselines use the same result;
positive LOGFONT heights still request a cell of exactly that height. This avoids
rounding a fractional font extent upward into an extra pixel of dialog height.
References: Microsoft TEXTMETRIC and OpenType Windows metrics; Wine's published
outline-metrics rounding change:
https://www.winehq.org/pipermail/wine-cvs/2013-April/094695.html

Classic popup borders share the raised-edge renderer for both command-bar menus
and tracked context menus. Separators draw system shadow and highlight lines.
