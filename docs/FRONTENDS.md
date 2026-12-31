# Frontends and controls

User workflows for Desktop, Steam Deck and Android. Use the [settings reference](OPTIONS.md)
for option lists, [Graphics](GPU.md) for rendering, [Snapshots](SNAPSHOTS.md) for
checkpoint internals, and [Build and release](BUILD.md) for installation/builds.
Deck setup is covered in the [Steam Deck guide](STEAMDECK.md).
Unless a heading or paragraph specifies a host platform, workflows apply to both
Desktop and Android. The library groups games and images under **Gizmondo**,
**PocketPC/WinMobile** and **WinCE Images**. Desktop also lists **Recordings**.
Windows CE filesystem import, profiles and private device storage are covered in
the [Windows CE guide](WINDOWS-CE.md).

- [Import and launch](#desktop-focus-and-import-launch-settings-prompt)
- [Add data](#adding-data-to-an-installed-game) and [remove games](#removing-library-games)
- [Local ActSync](#local-actsync)
- [Desktop toolbar](#desktop-button-toolbar) and [snapshots](#experimental-snapshots)
- [Default bindings](#factory-input-profiles), [input editor](#visual-input-editor--desktop-and-android) and [shortcuts](#colors-physical-feedback-and-host-shortcuts)
- [Touch grid](#touch-zone-mapping), [stylus](#pocketpcwinmobile-right-stick-stylus-modes) and [motion input](#pocketpcwinmobile-accelerometer)
- [Android controls](#android-controls) and [image fitting](#image-geometry-and-input)
- [Session diagnostics](#session-diagnostics)

## Desktop runtime launch profiles

Run `pockethle-gui` normally or with `--steam-deck`. The profiles use `config.json`
and `config-steamdeck.json`, respectively, while sharing the game catalogue and
per-game data. Both start windowed at 1280×800 physical pixels, capped to the
monitor. To start a game directly, pass its library ID or unique display name.
For example, `pockethle-gui "Game name" 0` requests fullscreen. Use `1` for
windowed play or omit the display argument.
See [Steam Deck setup](STEAMDECK.md) for Proton and Steam shortcuts.

## Local ActSync

Each [Windows CE image](WINDOWS-CE.md#import-and-launch) or
[GTShell installation](GIZMONDO.md#make-your-own-zip-from-prepared-files)
has its own library, partnership and sync history. Updates preserve them.
Uninstalling the image removes them. If only the host library is lost,
**Enable ActSync** reuses the image’s recognized `PocketHLE` partnership.
It cannot recover records that existed only on the host. Other PCs keep their slots.

- **Desktop** — Open **Features → ActSync (F4)**.
- **Android** — Hold **Start** on the controller and select **ActSync**.
  On touchscreens, tap **Menu → ActSync** or hold the **Menu** button.
  Other titles have no ActSync entry.

**Enable ActSync** or **F4** connects and syncs a running image. To sync changes in both directions,
choose **Sync now** in PocketHLE-Reborn or **Sync Now** in the ROM’s
**Connection Status** dialog.
A successful sync leaves the device connected and up to date unless
**Disconnect when complete** is checked. If the ROM lacks dialog resources
or CE 6 lacks `Windows/udp2tcp.exe`, use PocketHLE-Reborn’s panel.

**Library** counts local records. **Device** counts guest records at startup
and on sync. Guest contact edits refresh the count even when disconnected,
without copying data. A dash means unread. **Last successful sync** survives
restarts and advances only when nothing was skipped or in conflict
(UTC on Desktop, local time on Android).

Desktop uses the built-in browser. Android uses the system picker for
**Send Files** and **Import to library**. For **Receive Files**, select a file
on the emulated device, then choose its name and location in Android’s save
dialog. For **Export library**, select the format, then use the same Android
dialog. For multiple messages, choose a parent folder in Android instead.
PocketHLE-Reborn creates a new `library.mail` folder there.

- **Import to library** accepts UTF-8 `.vcf`, `.ics` and `.eml` files up to
  8 MiB and 5,000 items per file. It syncs immediately when connected, except after a snapshot restore.
- **Import contacts from this device** (Android) asks for Contacts access
  and imports one card per distinct name and phone number into the current
  library. The same limits and sync rules apply. Android contacts stay unchanged.
- **Export library** offers `library.zip` with this image’s database and
  one file per contact, event, task and message. Sync first to include guest
  changes. The ZIP is unencrypted and cannot be imported directly.
  Choose `.vcf` for contacts or `.ics` for events and tasks together.
  Use `.eml` when the Inbox contains one message, or `.mail` for a new
  folder containing all messages.
- **Send Files** and **Receive Files** create a new file up to 16 MiB.
  The original name is suggested when saving on Android.
  With only `rapisrv.exe`, device access is limited to file transfers.

Keep the same UID or Message-ID when editing. A contact without a UID gets
one on its first device edit. Export the updated contact before editing it
elsewhere. Ambiguous matches cause conflicts. Contacts commit separately
from calendar, tasks and mail. Retry **Sync now** after a partial failure.

| Import | Fields synchronized in both directions |
| --- | --- |
| vCard (.vcf) | Contact name and first phone number |
| iCalendar (.ics) | Appointment title, start, end and location, including all-day events |
| iCalendar (.ics) | Task title, start, due date and completion |
| Email (.eml) | ActiveSync Inbox, text or HTML preview and downloaded attachments |

**Calendar.** Use dates or UTC timestamps. Daily, weekly, monthly and yearly
series accept an interval, an end date or count, and excluded dates. Weekly
series can specify weekdays. Use a fixed day of the month for monthly and
yearly events. Named time zones, edited individual occurrences and advanced
rules are unsupported.

**Mail.** Import one message per file. PocketHLE-Reborn decodes multipart messages,
Base64 and quoted-printable. The library keeps the original MIME message until
a device edit. WinCE gets a text representation and up to 32 attachments in
`\Windows\Attachments`. Device edits can produce a simpler text message with
attachments. The device limits inline headers to 4,096 UTF-16 units and
bodies to 30,000. Sync never sends mail.

**Deletions.** Sync automatically propagates deletions in both directions
for previously synced records. If a synced field changed on the remaining
copy, ActSync keeps it and reports a conflict. A missing database does
not count as a deletion.

**Snapshots.** Disconnect before saving or restoring. After a restore, F4
reconnects without merging. Check your data before choosing **Sync now**.
The image’s local library and attachment files are not rolled back with the snapshot.

Unsupported items may stay local. Each unencrypted library holds up to
10,000 items and 64 MiB of serialized data.

## Desktop button toolbar

The toolbar groups **Game library**, **Settings**, **Features**, **Snapshot** and
**About**. Small windows scroll horizontally. **ZL/ZR** (L2/R2) step through
enabled toolbar buttons. **North** returns to the page. **L/R** (L1/R1)
change library tabs. **West** opens search on the games page.

Use the D-pad or left stick to navigate. In the library, directions stop at
row edges. Down reaches the nearest card in a shorter final row. In the file
browser, L goes to the parent folder, R cycles zones and East refreshes.
In settings, up/down moves between controls and left/right adjusts sliders.
**South** (bottom) activates the
control. In an open list, up/down browses, South confirms and **North** (top)
goes back without changing the value. **East** (right) opens the game menu,
refreshes the file browser or switches symbols on the virtual keyboard.
The bottom bar shows SDL3's face button labels (A/B/X/Y or × ○ □ △).
Arrows (↓ → ← ↑) indicate positions when a label is unknown. Shoulders
and triggers are named by position.
See the [Steam Deck controls](STEAMDECK.md#library-and-settings).
While a game runs behind a settings page, **Return to game** replaces
**Backup** and **Restore** in the **Game library** group.

Features provides **Upscale ×2**, **Scaling Filter**, **Rotation**,
[**Shaders (F3)**](OPTIONS.md#shaders), **Fullscreen**,
**Screenshot**, **Record video** and [**ActSync (F4)**](#local-actsync).
Click **Shaders** to open the shader library. During play, press **F3**
to toggle the current display shader. See [display actions and settings](OPTIONS.md#other-launcher-and-in-game-actions)
for window sizing, and [Scaling Filter](OPTIONS.md#presentation-filter) for the selection
saved to each entry. Fullscreen gameplay hides the host toolbar.

Leaving a game restores the library's previous window geometry and fullscreen
state. About returns to its originating page without discarding a settings draft.
Library Backup/Restore is separate from game snapshots and is unavailable during
a game or import.

A confirmed update of an existing game keeps its save directory, custom
settings and snapshot file. Restoring that snapshot still requires a compatible
executable. Launcher-wide preferences are saved to the active profile's config
file independently of the shared game catalogue.

PocketHLE-Reborn recovers an interrupted import, removal or catalogue edit when the
library is next opened. It rolls back to the last completed state, including
the original installation and its saves and snapshot slot. If a recovery file
cannot be read or an installation directory cannot be restored, keep the files
at the path reported in the error. Restore or repair that library before
retrying the original operation.

Edits from two settings screens to different preferences in the same profile
are kept together. If both screens change the same preference to different
values, the later save reports a conflict. Reload settings from the library
and retry the intended change. A structured preference such as the binding map
is treated as one preference. Standard and Steam Deck profiles have independent
settings files.

## First-import setup

When offered, setup runs once per platform in a batch, before individual
game settings. **Keep current settings** preserves the current defaults.

- **Gizmondo** offers graphics and hardware connection defaults on both hosts.
- **Android** also previews Gizmondo and PocketPC/WinMobile touch controls. Rotating
  the preview only changes the preview.
- **Windows CE** introduces [image requirements and storage](WINDOWS-CE.md)
  without changing emulation settings.

## Desktop focus and import launch-settings prompt

Double-click a game on Desktop, tap it on Android or press **South** to start.
Open the tile’s **…** menu or press **East** for **Settings** and file
actions. On Desktop, **Game options** opens settings for the running
game or, when idle, the selected game.

### Import a game, collection or operating system

For a [supported Windows installer](../README-DETAILED.md#pocket-pc-installers)
such as **Harry Putters Crazy Golf v1.0** (PackageForTheWeb) or **Geopod 1.0** (nested InstallShield),
select the original `.exe` in **Import**. PocketHLE-Reborn extracts the game directly.

MSZIP-compressed CABs require complete blocks. If a packer truncated a block,
import stops even when the stored checksum is valid. Obtain an intact copy
of the installer. Missing data cannot be recovered from that checksum.
The existing installation remains in place.

For a Windows Installer package, select the original `.msi` file. Desktop,
Android and `pockethle import` use the shared library importer. It checks the
compound file's installer class and inspects root CAB streams. MSI file keys
can omit extensions, so members of a desktop MSI cabinet are checked by
signature. Ordinary CAB imports retain their existing selection rules.
The reader limits root entries to 4,096 and probes at most 256 components
per desktop cabinet. It rejects over-budget scans instead of offering a
partial choice. A single supported variant follows the usual import flow.
For multiple variants, the CLI directs the user to the graphical selector.

For ZIP and RAR bundles, a launchable guest executable in the outer archive
takes priority over installer files. Otherwise the importer inspects the
staged members together, preserving directory names for InstallShield volumes.
Identical cabinets appear once. Distinct cabinets with the same filename in
different directories remain separate choices. The installer scan accepts up
to 4,096 outer files, six levels below the outer archive and 32 distinct
cabinets. Its 256 MiB decoding budget includes outer file contents and nested
decoding. These limits apply to installer detection after archive extraction.

Selecting a cabinet prepares a private installation. If selection fails,
you can try another candidate. Cancelling an update leaves the current game
and its saves in place. For a single unambiguous installer, `pockethle run`
can use a temporary library for an MSI or a ZIP/RAR bundle. Use the graphical
importer when the package requires a choice.

Ordinary ZIP and RAR game imports and the CLI use the same staged extraction
in `pocket_library::archive_path`. Both slash styles separate directories.
Repeated separators and single-dot components are normalized. Trailing NUL
padding is allowed, but embedded NULs, rooted paths, parent components and
non-portable Windows names stop extraction. Directory spelling follows the
first occurrence under ASCII case folding. Two files cannot claim the same
destination. Nested CLI ZIPs cannot replace files already staged by the package.
The caller discards the temporary tree on failure. Backup restore and adding
data to an existing game keep their separate validation and publication rules.

Follow the prompts that apply to your file. PocketHLE-Reborn skips choices it can
resolve automatically. You can cancel before installation. Replacing an
installation requires explicit confirmation.

```mermaid
flowchart TD
    A[Import] --> B[Select a CAB if offered a choice]
    B --> C[Choose a platform if detection is ambiguous]
    C --> D{What are you importing?}
    D -->|PocketPC/WinMobile game| E[Choose the launch EXE if asked]
    D -->|Windows CE image| F[Choose the CE profile if asked]
    F --> G[Choose Explorer for the desktop or another EXE]
    D -->|Gizmondo game or collection| E
    D -->|GTShell profile| H[Recognize the shell and its storage]
    E --> I[Confirm any updates to installed entries]
    G --> I
    H --> I
    I --> J[Install or update]
    J -->|New standalone demo card| K[Keep launcher or separate games]
    J -->|Other imports| L[Confirm or edit each name]
    K --> L
    L --> M[First platform setup if offered]
    M -->|Each new PocketPC/WinMobile game| N[Compatibility]
    M -->|Other entries| O[Library]
    N --> O
```

For CAB imports, PocketHLE-Reborn identifies the application by its declared name,
publisher and installation directory. The installer filename can change.
Without a declared name, only an identical CAB matches.

Updates keep saves, settings and the previous name. Cancelling a rename keeps
the suggested name and the installed entry. For a collection or split card,
confirm each name in turn. Use **Rename** later to change it.

### PocketPC/WinMobile compatibility

**Compatibility** opens for every new PocketPC/WinMobile game, including games without
OpenGL ES. Check the proposed settings and choose **Confirm**, or choose
**Save and open game settings** to apply them before reviewing other options. Use the D-pad or
stick to navigate and the south button to select.

- **Processor profile** comes first for native ARM games. Keep **Unicorn ARM CPU**
  for full speed or choose a [historical profile](OPTIONS.md#how-cpu-speed-profiles-work)
  to approximate the original speed. For 3D, choose Unicorn or a profile
  that includes a GPU. Change it later in the game's **Settings**.
  Manage [custom devices](HW_PROFILES.md) under **Platforms → Hardware profiles**.
- **Orientation** and **Resolution** set the dimensions the game sees.
  **Auto** estimates a portrait size from the executable. If the image is cropped, try an explicit resolution. Choosing landscape switches
  to a matching explicit size when available. If only the picture is sideways,
  use the rotation button during play. It leaves the game dimensions unchanged.
- **OpenGL ES profile** appears when detection leaves the driver choice open.
  A CPU/GPU pair selects its own driver. See [GPU detection](GPU.md#pocketpcwinmobile-graphics-compatibility-options).
- Some games also show advice about the frame rate limit in this dialog.

#### How the initial resolution is chosen

For a new Pocket PC game, a single VGA or WVGA label in the package filename
can set the initial resolution. For example, `game-WVGA.cab` selects 480×800
and `game_800x480.zip` selects landscape. A selected CAB takes precedence
over the enclosing archive. An unlabelled member inherits the outer hint.
Multiple conflicting labels or a smaller panel label disable that hint.
Updates keep the saved resolution, including **Auto**. You can change it
in **Settings**. The CLI accepts `--screen WIDTHxHEIGHT` as an override.

**Auto** uses the launch executable. For native ARM Windows CE programs,
four nearby pairs of 480 and 800 in executable code can suggest WVGA.
The estimate is skipped for Thumb and managed images, or when the scanner
finds evidence of another layout. Constants can have other uses, so this
estimate does not establish which screens a game supports. Without a WVGA
estimate, a positive `CEUX/HI_RES_AWARE` flag selects VGA (480×640).
Otherwise the default is QVGA (240×320). An explicit resolution bypasses
the estimate. Gizmondo keeps its own display rules.

### Child processes in native CLI runs

With `pockethle run`, a native Pocket PC launcher can start another
executable through `CreateProcessW`. Each child has its own CPU, thread
and slice budget. It inherits the mounted guest paths, screen size and
graphics settings. A child waits until the caller has published its
handles. If the caller exits first, the CLI cancels that pending start.
Already released children can outlive their launcher.

Input, frame limits and screenshots follow the foreground process. A
background helper does not take focus merely by starting. The host window
stays on the main thread. Closing it or reaching the frame limit stops the
whole run. Audio and trace files have separate names for each child, such
as `sound.process-2.wav` alongside `sound.wav`.

A rejected executable returns a launch error to the guest. The caller can
also inspect a child's nonzero exit code. A worker panic or emulator
execution error stops the run and reports a CLI error. Windows CE images
use the session runner. Native CLI runs do not expose the synchronous
`SDCreateProcess` handoff, and Gizmondo keeps its existing launch path.

### Switch an executable or add files

Some PocketPC/WinMobile installers include separate software and 3D builds. Automatic
selection follows the [hardware profile](OPTIONS.md#how-cpu-speed-profiles-work).
**Switch Launch Executable** pins an installed EXE for a PocketPC/WinMobile game or
Windows CE image. The selected EXE still needs a compatible profile.

To install a different EXE or additional files, choose **Add/Replace Data**
while no game is running or stopping.

```mermaid
flowchart TD
    A[Switch Launch Executable] --> B[Choose an installed EXE or cancel]
    C[Add/Replace Data] --> D[Select a file, destination and subfolder]
    D --> E[For ZIP files, extract contents or copy unchanged]
    E --> F[If offered, keep the current EXE or select a new one]
    F --> G{File conflicts?}
    G -->|Yes| H[Review conflicts and choose how to proceed]
    G -->|No| I[Apply data]
    H -->|Confirmed| I
    I -->|No EXE selected| J[Done]
    I -->|EXE selected| K[Set launch EXE]
    B -->|Confirmed| K
    K -->|PocketPC/WinMobile| L[Compatibility]
    K -->|Other platforms| J
    L --> J
```

## Adding data to an installed game

Check the destination shown above the conflicts. **Merge** overwrites the
listed files and keeps the others. **Clear folder and import** removes all
writable files and subfolders there, including unrelated files. Read-only
files remain available. Clearing requires a fully readable folder. At
**Device Root**, use **Merge** or **Cancel**. Select a subfolder to clear it.

| Entry | Available destinations |
| --- | --- |
| PocketPC/WinMobile | Application Folder, My Documents, Device Root (shared) |
| Windows CE image | Application Folder, My Documents, Device Root |
| Gizmondo game | Application Folder, My Documents, SD Card |
| GTShell | Flash Disk2, Flash Disk, Windows, SD Card |

On PocketPC/WinMobile, use **My Documents** for private files or **Device Root (shared)**
for files other games can use. See [library storage](VFS.md) for path precedence.

Select **Use this folder** at the destination root or in a subfolder.
**New folder** creates and opens one folder at a time. Repeat for nested
folders. Created folders remain if you cancel the import.
**Extract contents** preserves the ZIP directory structure.
**Copy ZIP unchanged** stores the archive as a file.

An EXE added to **Application Folder** can become the launch executable.
**Device Root** offers this choice only for Windows CE images. A Gizmondo
game’s **SD Card** serves both `\SD Card` and `\Storage Card`.

PocketHLE-Reborn rejects unsafe archive paths and special files. It stages the
files before installation and rolls back changes if an operation fails.
If recovery needs manual action, the error gives the retained recovery path.

To replace a whole GTShell card, use **Import SD card** in the shell launch
options. Select a ZIP or VHD and confirm replacement if the card is nonempty.
This is separate from adding files to a folder.

## Manuals and video add-ons

When a supported Windows installer bundles data CABs targeting the game's
folder or its subfolders, PocketHLE-Reborn installs them alongside the game. If an
older import is missing files, reimport the original installer and confirm the
update. For example, this restores `movies\b.vsp` for **Strippoker II**.

For separate CABs, import the base game first. Use **Import** again for each companion CAB,
then confirm the update to the existing game. This installs the files and
registers their locations. For example, after importing the Manual and Video
CABs for Age of Empires, open its launcher and choose **View Manual** or
**View Intro Video**. Confirm the game's prompt to start the movie.

When the guest has no file association, PocketHLE-Reborn can open these local files
from the game through `ShellExecuteEx`.

- **HTML help** (.htm or .html) opens in a basic offline reader. Tap blue
  links to change pages, **Up** or **Down** to scroll, **Back** to return
  and **Close** to resume the game. It displays text and local images.
  Scripts, remote pages and downloads are disabled.
- **Video** (.wmv, .asf, .avi, .mp4, .mpg or .mpeg) opens in the built-in
  player when the build includes static FFmpeg and supports the codecs.
  Enter pauses or resumes playback. Escape stops it.

Registered guest applications keep priority. Neither viewer launches an
application on the host.

## Removing library games

**Remove** asks for confirmation and deletes installed files, saves and per-game
settings. It is unavailable while a game session is running or stopping.
The confirmation starts on **Cancel**. Press down to select removal,
then South to confirm. North cancels. On Desktop, Enter confirms game removal
and Escape cancels.

## Library tile metadata

Tiles show the saved resolution, detected graphics API and **Custom settings**
when overrides differ from defaults. The per-game presentation filter is saved
independently of this indicator. API labels come from the selected executable
and relevant local dependencies; they describe static evidence, not a live renderer
trace. **Information** shows additional detected hardware and executable details.
Replacing or switching an executable refreshes its detection.

For PocketPC/WinMobile, the tile, **Information** and **Automatic** share the same target estimate. A **+** means a
retained CAB raised the native EXE target to a supported installation minimum.
**CE 3.0** covers Pocket PC 2000 and 2002. **WM** means Windows Mobile.
**Information** shows the raw EXE target and CAB bounds separately.
These labels do not certify compatibility or change a manual setting.

Windows CE image tiles show the selected device profile, or **WinCE** if no
profile is set. Change it in **Device Identity → Windows CE profile**.

Android refreshes the catalogue in the background. Platform tabs filter the
loaded catalogue, and unchanged cards reuse their artwork and metadata.

<a id="experimental-desktop-snapshots"></a>
## Experimental snapshots

Each library entry has one snapshot slot. Disconnect ActSync first.

| Action | Desktop | Android |
| --- | --- | --- |
| Save | **Save Snapshot**, F5 | **S**, upper-left physical window corner |
| Restore | **Restore Snapshot**, F6 | **L**, upper-right physical window corner |

Save becomes available after the game produces a frame. On Desktop, restore
the running game or select an entry in the library and press **F6**. On Android,
start the game first. **S** and **L** appear after its first frame and hide
while tuning a shader. An empty slot does nothing. Both commands can also be
assigned to a controller. A successful save replaces `snapshots/snapshot-01.bin`
under the [library entry's directory](VFS.md#inside-each-entry).
The saved timestamp appears in Desktop tooltips and Android success messages.
Controls are disabled while an operation is pending.

Restore requires the matching executable, mounts and compatible emulated-device
settings. Guest-held buttons and stylus presses are released on restore. Failures
use the [diagnostic dialog](#session-diagnostics); a failed save keeps the previous
slot. See [snapshot coverage and file behavior](SNAPSHOTS.md) for supported
resources, writable-file rollback, process groups and external-service limits.

## Factory input profiles

These bindings apply during play. For launcher controls, see the
[Desktop toolbar](#desktop-button-toolbar). On a keyboard,
**Down Arrow** sends **Action** to PocketPC/WinMobile and **Play** to Gizmondo.
To change a key or button, open the [input editor](#visual-input-editor--desktop-and-android).
For on-screen buttons, see [touch controls](#touch-zone-mapping).

Saved assignments can override these defaults.
Number-row keys work with AZERTY and QWERTY layouts.

| Physical input | PocketPC/WinMobile | Gizmondo |
| --- | --- | --- |
| Keyboard Z / Q / S / D | Up / Left / Down / Right | Up / Left / Down / Right |
| Keyboard ↑ / ↓ / ← / → | A / Action / C / B | Stop / Play / Rewind / Forward |
| Keyboard 1 / 2 / 3 / 4 / 5 | P1 / P2 / P3 / P4 / unassigned | Home / Volume / Brightness / Geofence / Power |
| Keyboard A / E | Unassigned | L1 / R1 |
| Keyboard Tab / Escape | Tab / Escape | Unassigned |
| Keyboard ² / grave | Center tap | Unassigned |
| Keyboard T | Turbo | Unassigned |
| Keyboard P | Stylus click / mode | Unassigned |
| D-pad / left stick | Directions | Directions |
| Controller L1 / R1 | P1 / P2 | Volume / Home |
| Controller L2 / R2 | P3 / P4 | L1 / R1 |
| Controller North / South | A / Action | Stop / Play |
| Controller East / West | B / C | Forward / Rewind |
| Left-stick click | Esc | Unassigned |
| Right stick / R3 | Stylus movement / click and mode | Unassigned |
| Guide/Mode short press | Tab | Unassigned |
| Extra/Misc1 short press | Rotation | Rotation |

PocketPC sends P1–P4 as `VK_APP1`–`VK_APP4`. These application buttons
have no scan codes in the emulated US keyboard layout.

To resume a minimized PocketPC/WinMobile game, tap the title bar (left edge at 90°
counter-clockwise). Release and press any held keys again. A GAPI window
receives deactivation before it needs to call `GXSuspend`.

Guide and Extra are customizable and have no default hold action. Extra requires
an OS-delivered input. Android has no standard adapter for it. Android prompts
use input metadata or positional names. See [Desktop prompts](#desktop-button-toolbar)
for SDL3 labels.

## Android controller navigation

In PocketHLE menus, **South** (bottom) activates and **North** (top) goes back.
In the library, use L/R for tabs, ZL/ZR for toolbar actions, **East** (right)
for the game menu and **West** (left) for search. Back leaves the toolbar before
closing a search. Controller hints appear in the launcher and settings during
controller use. Android controls system file
pickers and the on-screen keyboard. In Input, up/down moves between controls
and left/right adjusts the selected slider.

## Visual input editor — desktop and Android

Open **Input** and select **Keyboard** or **Controller**. Choose the PocketPC/WinMobile or Gizmondo device
profile, then select an input on the diagram or in the list to inspect it.

To change an assignment:

1. Choose **Assign an input…**. Its page-specific shortcut is **Ctrl+Enter** for
   keyboard or **L3 + R3** for controller. Release the launch chord before capture.
2. Press and release the physical input. A hold of at least **650 ms** selects
   its long action; a shorter press selects its short action.
3. Choose a command, then **Assign another input** or **Save and finish**.
   Choose **Unassigned** to clear that short or long action.

During controller capture, the next button is the input to assign.
Once the command list opens, use up/down to browse and Enter/South to accept.
Use North to cancel, Escape on Desktop or system Back on Android.
North also cancels while waiting for a keyboard key.
**Back to overview** leaves the draft unsaved. Reset restores that input device's
factory bindings for both profiles; it still requires Save. Android loads bindings
at game launch, so restart a running game after saving.

A short-only guest binding acts immediately and can be held. Adding a long action
defers short until release, producing an 80 ms pulse; the long action suppresses
short once its threshold is reached. Focus loss or disconnection cancels pending
holds and releases owned inputs. Explicit short/long assignments precede touch-grid
and ordinary stylus routing; reserved controls always take priority.

### Colors, physical feedback and host shortcuts

Blue identifies guest commands, green stylus actions, purple host shortcuts,
amber long presses, gray unassigned inputs and red reserved controls. Cyan/teal
feedback shows physically held inputs. **Unassigned commands** lists commands
without bindings, including Save/Load Snapshot.

View/Select and Menu/Start are reserved. On Desktop, a valid custom fullscreen
binding replaces the short View press during gameplay. Holding View still works.

| Input | Short press | Hold (650 ms) |
| --- | --- | --- |
| View/Select | Fullscreen | Return to library |
| Menu/Start | Next scaling filter, or capture actions during Desktop texture capture | Toggle recording on Desktop or open the Android session menu |

During Desktop texture capture, tap **Menu/Start**, use up/down to choose
**Save** or **Cancel** and press **South**. **North** resumes play with the
capture still running.

Host shortcuts take priority over assignments and touch grids. Desktop reserves
physical F3–F12; Android reserves F3–F4 and F7–F12. In this table, unqualified actions
apply to both platforms:

| Key | Action |
| --- | --- |
| F3 | Toggle the current display shader without changing the scaling filter, pack or saved settings. In Tune Shader this toggles Original. |
| F4 | Connect and sync a Windows CE image or GTShell without opening the panel |
| F5 / F6 | Save / Restore Snapshot on Desktop |
| F7 | Next rotation |
| F8 | Return to library; unsaved drafts are discarded |
| F9 | Next scaling filter for the running application |
| F10 | Screenshot on Desktop |
| F11 | Toggle video recording on Desktop |
| F12 | Toggle fullscreen |

F5/F6 have no fixed snapshot action on Android; use S/L or assigned controller
commands. F10/F11 remain reserved without an action on Android. Screenshot assignments
are Desktop-only. PocketPC/WinMobile also reserves the controller's right-stick directions
and R3. Reserving a physical host key does not reserve its guest virtual-key code:
Gizmondo Power can still send guest F11 through the default keyboard **5**.

## Direct keyboard input

In the game's **Settings → Controls → Control mode**, choose **Direct Keyboard** and relaunch
the application to send keys directly to it. On Desktop and Android, only the
centered orange system buttons remain visible in this mode. Select **Normal**
to restore the on-screen controls. Direct Keyboard is the default for Windows CE
images. PocketPC/WinMobile applications use game bindings by default. For a virtual
machine launched by a PocketPC/WinMobile application, enable this on the launcher entry.
The setting also applies to its child processes.

PocketHLE-Reborn keeps its reserved shortcuts. Direct input temporarily disables phone
keypad mapping, action/P swaps, tilt and accelerometer remapping, and touch zone
or grid mappings. Selecting another mode and relaunching restores its saved settings.
The PocketPC/WinMobile gamepad dead zone and ordinary pointer input remain available.

## Touch zone mapping

In a PocketPC/WinMobile game's **Controls**, choose **Touch zone mapping**. **View Grid**
previews saved assignments without launching; **Configure Grid** starts the game
with a live overlay and these controls below the image:

| Control | Controller shortcut | Effect |
| --- | --- | --- |
| Grid-size selector | L1 + R1 | Cycle grid sizes |
| Configure Grid | L2 + R2 | Enter editing |
| Resume Game | North | Save and return to play |
| Clear selected assignment | L3 + R3 | Remove the selected cell's binding |
| Clear Grid | Down from the last row, then South | Remove all bindings, retaining dimensions |

Navigate cells in four directions. With bindings present, Down from the last
row reaches **Clear Grid**. Up returns to the same cell.
These chords apply only during the grid-configuration session. Editing dims the
image and captures input while the game continues running. Select a cell, then
press a keyboard key, controller input or Android virtual control to bind it.
**Resume Game** saves edits, restores brightness and returns input to the game;
resume before quitting to retain edits. A size chosen outside editing saves
immediately. Changing dimensions clears assignments.

Landscape grids range from **4×3 to 8×7**; portrait transposes dimensions and
assignments (**3×4 to 7×8**). Host-reserved inputs and current PocketPC/WinMobile stylus
keyboard keys are refused. Reassign a stylus key in Keyboard bindings first if
you want to use it in a grid. Bound grid keys generate touches rather than ordinary
guest keys; explicit short/long assignments retain priority. Touch-steering tests
remain available without launching a game.

## PocketPC/WinMobile right-stick stylus modes

On Desktop, the left mouse button acts as the stylus. The right mouse button
delivers native right-button messages to the guest window under the pointer,
using the same scaling, clipping and rotation as left-button input. Both buttons
retain their releases outside the image; focus loss releases each held button.
Windows CE applications decide which context menu to display. Stylus tap-and-hold
remains a separate guest gesture, not a synthetic left click on right-button input.

The controller right stick is fixed to the stylus. **Double-click R3** within
200 ms to switch mode; keyboard **P** defaults to the same gesture and can be
reassigned. Keyboard stylus directions and the Android aim pad use the current mode.

| Mode | Movement | Single click (R3 or assigned key) |
| --- | --- | --- |
| **Stick** — initial mode each session | Held drag, with edge lift/recentering | No action |
| **Pointer** | Move a visible crosshair | 60 ms stylus tap at the position captured on release |

A double-click switches on release without sending a guest tap. **Stylus speed
(pixels)** applies to both modes, scaling with logical resolution rather than
host zoom or GLES internal resolution. Physical touch and active grids take
priority. Focus loss, disconnection and touch/grid transitions cancel pending
clicks and release synthetic presses. Focus and rotation preserve the mode.

## Smartphone keypad mapping

For PocketPC/WinMobile games designed for a phone keypad, enable **Smartphone keypad mapping**
in the game's Controls settings, then relaunch. Desktop and Android replace the
button labels with the phone keys sent to the game. Your saved keyboard/controller
bindings still select those logical buttons; the input editor keeps their original
command names. See the [mapping table and interactions](OPTIONS.md#controls).

The option also permutes virtual button positions. Each moved button retains its
logical identity and delivered phone key; screen, directional controls and button
slot dimensions are unchanged. With **Swap action / P buttons** disabled:

| Layout | Top row | Bottom row |
| --- | --- | --- |
| Android Classic portrait | F1 · 1 · 3 · F2 | Enter · 7 · 9 · 5 |
| Desktop and Android Classic landscape, left bank | F1 · 1 | Enter · 7 |
| Desktop and Android Classic landscape, right bank | 3 · F2 | 9 · 5 |

Desktop keeps both banks beside the game regardless of window shape. Android
Classic uses the same keys in Normal and Big sizes. Android Controller keeps
F1 and 1 on the left, 3 and F2 above the right diamond, and 5, 7, 9 and Enter
at the top, left, right and bottom of that diamond. The guest toolbar keeps
`*`, `0` and `#` in all three layouts.

Phone mode keeps the host controls, game screen, D-pad and stylus stick in place. The desktop toolbar
stays above the game; the Android portrait toolbar stays below the controls.

**Swap action / P buttons** still applies before phone-key conversion, including
the action buttons moved into the guest toolbar. Labels and delivered keys follow
the resulting logical identity. Saved keyboard/gamepad assignments are unchanged.
Disabling the phone option restores the original virtual button positions on the
next launch.

## Center tap

The assignable PocketPC/WinMobile **Center tap** command taps the logical screen centre
for 60 ms. Holding it does not repeat or extend the tap. Real touches and grid
strokes take priority. The default key is **² / grave**; Guide sends Tab instead.

## PocketPC/WinMobile accelerometer

Guest sensor input comes from a physical accelerometer or simulated directions.
Choose the source in [PocketPC/WinMobile settings](OPTIONS.md#global-pocketpcwinmobile-options).
Override the source per game in **Settings → Controls → Tilt input (accelerometer)**.
Desktop tries the SDL host sensor, then the selected controller's sensor.
Android uses the device sensor.

Simulated buttons override the stick on their axis; opposite directions cancel.
Full input supplies up to 0.5 g per enabled axis. Neutral rests flat, screen up.
Physical reads require an available sensor and a sample less than one second old.
A game decides how to use readings; steering tilt does not imply acceleration.

Native interfaces share one device-coordinate sample: X right, Y down, Z out of
the screen. Flat screen-up gravity is approximately `(0, 0, -1000)` counts.
Presentation rotation is undone once before interface encoding.

| Interface | Access / result |
| --- | --- |
| HLE `HTCSensorSDK.dll` | Open(1), GetDataOutput, Close; 20-byte result begins with signed XYZ, about 1,000 counts/g; read success is 0 |
| `SEN0:` | CreateFileW + DeviceIoControl `0x01000001`; six bytes of signed 16-bit XYZ, including the legacy zero-length request form |
| `ACC1:` | CreateFileW + DeviceIoControl `0x80122ef0`; unsigned 16-bit XYZ in 0–4095 |

Game-supplied HTC SDKs load normally. Teeter's SDK reads ACC1 and returns 1 on
success. ACC1 encodes signed counts as `(2048+x, 2048+y, 2048-z)`, clamped to
0–4095, so its decoded result matches SEN0 without applying rotation twice.
Stream handles are released with CloseHandle.

### Physical accelerometer mapping

This is the reverse conversion: **real tilt → arrows or aiming**. Enable it in
per-game Controls; see [OPTIONS.md](OPTIONS.md#per-game-pocketpcwinmobile-options) for
sensitivity and output choices. Relative aiming does not activate the visible
pointer or touch-grid bindings; direct touch takes priority.

`pocket-session::input::AccelerometerKeys` shares calibration, filtering,
rotation, digital hysteresis, source merging and relative aiming across both
frontends. SDL3 or Android SensorManager supplies samples. The first valid
sample sets neutral; lost focus, stale samples or grid editing releases inputs
and resets calibration on resumption. The per-game mapping defaults to off and
applies on the next launch. `KernelState::accelerometer_to_arrows` routes host
samples away from guest HTC/SEN delivery while enabled. Keep neutral and asserted
motion out of snapshots; stick output uses `StylusAim`.

## Android controls

Tap **Menu** or hold **Start** during play. **Settings** opens the current
title’s options. Press Back to resume. Launch options apply on the next start.
**Shaders** opens shader settings. Live tuning requires leaving controller
fullscreen and the grid session. Open the grid editor from the library.
Use **Exit emulation** to quit.

PocketPC/WinMobile offers **Classic** and **Controller** layouts, with separate **Normal / Big**
control sizing. Both keep touch controls outside the game image. Portrait uses a
compact bottom function bar; landscape leaves safety gaps below the physical
snapshot corners. The Controller layout places the stylus stick beneath the action
buttons in landscape and centres it at the bottom in portrait.

Gizmondo has a D-pad, action buttons, L/R and five device-function buttons, plus
host Menu and Full controls on Android. Its optional control-overflow setting allows overlap with the game.
Bigger controls can reduce the fitted image size. Layout previews use the same
controls and geometry as gameplay. FPS/IPS and CPU/GPU/RAM counters stay inside the game image. Snapshot
S/L stay at the physical window corners.

### Standalone Windows CE images

These images default to [Direct Keyboard](#direct-keyboard-input). Choose
**Normal** to show the game controls.

- **Desktop** uses the host keyboard and pointer. A running CE image ignores
  gamepad input outside host dialogs. **Exit** and **Rotate** remain available
  in the layout. Use the toolbar for fullscreen and snapshots.
- **Android** accepts a physical keyboard, mouse, finger or stylus. Touch and
  stylus use the primary pointer. **Menu**, **Full** and **Rotate** remain available. Hold **Start**
  to open the session menu even in Direct Keyboard mode.

Both hosts forward mouse hover, wheel and right-button events inside the guest display.

## Image geometry and input

The library card shows the main graphics API detected in the selected executable
and its local libraries. Some compressed files hide their imports. PocketHLE-Reborn can
read ordinal imports in supported UPX WinCE files (NRV2E-8) without changing the
file. If detection fails, the card omits the label. See [graphics settings](OPTIONS.md#graphics)
for the options that appear for each API.

For PocketPC/WinMobile games, open the tile’s **Settings → Graphics** to change the
**Orientation** and **Resolution** chosen at import. Choose orientation first
to see matching sizes. Standalone Windows CE images use **Screen** instead.
Restart the game to apply the new dimensions.

If the picture is sideways, press the rotation button during play or use **F7**
on a physical keyboard on Desktop or Android.
Each press turns the image 90° clockwise and adjusts touch and directional input.
PocketHLE-Reborn remembers the angle for this game without changing its screen size.

GLES internal resolution changes rendering density. [Historical speed profiles](OPTIONS.md#how-cpu-speed-profiles-work)
always use **Native** without changing the saved scale. The PocketPC/WinMobile processor
choice does not affect standalone Windows CE images. Input uses logical guest
coordinates mapped through the displayed rectangle, reversing rotation once.

Android fits standard PocketPC/WinMobile images to whole QVGA steps (240×320 portrait,
320×240 landscape), including native VGA and internally scaled GLES images.
Nonstandard aspect ratios fit proportionally. Gizmondo uses produced-image integer
fitting; controller fullscreen uses aspect fitting. Images too large to fit are
downscaled proportionally. Controls reserve space according to their layout.
Desktop fullscreen uses whole QVGA or WQVGA steps (320×240 or 400×240, with
portrait equivalents) for exact multiples of those sizes. Other images scale
in whole steps of the rendered size or shrink proportionally if needed.
Window zoom and [GPU render scaling](GPU.md#internal-resolution) are separate.

## Guest input delivery

`GetKeyState` and `GetAsyncKeyState` use the latest pending event for the
queried key, falling back to its held state. A release takes precedence over
a stale press without disturbing other keys. PocketPC/WinMobile keeps application
buttons (`0xC1–0xC4`) separate from GAPI face buttons (`0xD1–0xD4`).
Gizmondo retains the aliases.

The guest message pump repeats held keys in turn, setting bit 30 of
`WM_KEYDOWN`'s `lParam`. The defaults are 400 ms before the first repeat and
33 ms between rounds. Device keyboard settings can override these delays.
Built-in controls handle their own repeat.

`FrameHook` checks input and stop requests every 4 ms even on a static screen,
or sooner for a new frame or child launch. Pixel readback has a separate
4 ms polling interval that backs off to 250 ms during direct presentation.
[Static-image input validation](history/VALIDATION.md#static-directdraw-input-polling)

## PocketPC/WinMobile shell strip

Automatic shell layout hides the navigation strip for a native borderless window
covering the full panel. Work-area windows, captioned windows and dialogs retain
it. Explicit SHFullScreen requests take precedence. Shell dropdowns are drawn on
a temporary presentation copy so dismissal reveals the original game image.

## .NET Compact Framework games

Use the [PocketPC/WinMobile game import steps](../README-DETAILED.md#using) on Desktop
or Android. Keep the game's DLLs and resources with its executable. If asked,
select the game's `.exe`. PocketHLE-Reborn automatically uses its built-in interpreter
for supported .NET Compact Framework games.
Static metadata can identify System.Drawing, OpenGL ES, Direct3D Mobile and supported sensor use
in **Information**. This indicates interface use, not host hardware availability.
Managed GLES and Direct3D Mobile use the same [graphics settings](OPTIONS.md#graphics--desktop-and-android).
Both can start in software if GPU initialization fails. Windows Forms receives
a logical RGB565 image even when the GPU renders the scene.
The shared managed host displays single-button `MessageBox.Show(string)` dialogs
and waits for a tap on the button, Enter, Space or Escape. Long messages span
pages. The maximum message size is 4096 UTF-8 bytes. Checkpoints are unavailable
during a modal call.

Managed code can construct an empty `System.Text.StringBuilder`, append a
string or a supported object and obtain an independent string with `ToString`.
Live builders share a limit of 16 MiB of UTF-8 content per interpreter.

A managed entry point taking a string array receives an empty array.
A form shown by `Control.Show` can run a guest loop with
`Application.DoEvents`. The interpreter suspends at the call and resumes
on the next host tick, with a fresh callback budget. Suspended callers
must be ordinary void calls without exception regions. Nested event pumps
inside callbacks are unsupported. Closing the main form discards the
suspended call stack before dispatching closing handlers. Code after the
suspended loop does not run on this path. The main form receives virtual key
presses and releases through `KeyDown` and `KeyUp`.

Managed binary readers can share a cursor with a read-only asset stream
or a byte-array memory stream. Relative and root-relative asset names
resolve inside the executable's read-only mount. Parent traversal and
drive prefixes are rejected. File data is limited to 8 MiB per file and
32 MiB across open streams, subject to the instruction budget.
Absolute paths under the program directory accept ASCII case differences
and either path separator. At most 256 asset or memory streams can be
open at once. Closing a stream immediately releases its slot. Up to 16,384
stream identities, including closed streams, can be tracked until collection.

The managed wall clock uses UTC. `DateTime.Now` and `TimeSpan` use 100 ns
ticks. Actual clock resolution depends on the host. `Environment.TickCount`
uses elapsed session time.

[Managed Direct3D Mobile](GPU.md#managed-direct3d-mobile) games can save
[snapshots](SNAPSHOTS.md#managed-interpreter-state) between callbacks.
Finish pending resource locks and text or sprite draws first.

Detector Veles's emulated compass derives from tilt, not magnetic north.

## Desktop capture gallery

The **Recordings** tab contains screenshots and videos. South opens. West requests
deletion through a confirmation initially selecting Cancel. Up/down chooses,
South accepts and North cancels. East shares where supported. In the viewer,
South enters fullscreen. North leaves fullscreen, then closes the viewer.
Left/right seeks five seconds in videos. From the first row, press up to
select Refresh, then South to refresh.

## Desktop recording under encoder load

Recording uses its own selected 30/60 FPS cadence, independent of the game limit.
An overloaded encoder can capture fewer new images. MP4 holds missed images by
timestamp spacing; AVI repeats MJPEG samples. See [recording settings](OPTIONS.md#desktop-specific-graphics-and-recording).

## Windows/Linux native service parity

Windows and Linux use the same Desktop UI, layouts and controller workflows.
Hardware providers and permissions vary by OS; see [Gizmondo services](GIZMONDO.md).
Simulated GPS fixes work on both; the current native host-location provider is
Windows-only. Build with the normal release features for real CPU, audio and video;
[BUILD.md](BUILD.md) lists dependencies and platform requirements.

## Session diagnostics

Launch, runtime and snapshot failures use **Show details**, **Copy diagnostic**
and **Return to library**. A recoverable snapshot failure also offers **Continue**.
Dialogs support the same controller navigation as other launcher choices.

A user-requested stop is not an error. A runtime exception is an error regardless
of exit code; an application-defined exit code alone does not establish a crash.
Early nonzero exits or guest stderr can explain startup failures. Teardown warnings
alone do not explain an earlier exit. For fresh PocketPC/WinMobile CAB launches, the dialog also reports a clean exit
before two seconds with no image, or before one second with only a brief
display. Explicit stops and child launches are excluded from this extra check.
**Copy diagnostic** includes up to 32 recent startup events such as missing
files, registry queries, resource lookups and guest debug messages. Some probes are optional. Review the text for private data before sharing.

For a silent failure, include the selected
executable, settings and full log when reporting it.

## Desktop state ownership

The launcher coordinates workers, screen navigation and guest input. Keep the
following decisions in the owners under `frontends/pocket-desktop/src/app/components`.

| Event | Owner and contract |
|---|---|
| A game starts or ends | `FramePresentation` releases images before renderer retirement. Keep the summary until the next session. `RuntimeNotices` replaces both notice channels at launch. |
| A controller disconnects | `Gamepads` identifies lost controls. Release a guest key only after the last physical binding is up. |
| The grid editor opens | `GridSession` keeps editor modifier edges separate from live input. A requested preview belongs to one game and is consumed even when CE disables editing. |
| Focus changes | `StylusInput` clears motion from keyboard, gamepad and touch together. Send a neutral aim only if the previous vector was nonzero. |
| A batch completes | `ImportQueue` consumes the update flag once, retains prompt order and resumes any unfinished setup before advancing. |
| Startup prompts close | `StartupPrompts` returns the requested action. The launcher owns the game worker. |
| Game settings change | `CardCache` invalidates the affected presentation and analysis entries. |

The game menu uses one filtered list for controller navigation and pointer
selection. Both frontends follow `PreparedImport::next_review()` until commit.
Android reads `review.step` from JNI and cancels an unknown or missing step.
`tools/tests/test_frontend_parity.py` checks source contracts for labels and
update confirmation. Exercise the Android dialog separately when testing a release.

### Startup and input transitions

A GTShell card confirmation consumes its path once. Cancellation wins over
confirmation in the same frame. A running or pending game blocks replacement.
The prompt returns the operation to the launcher, which starts the worker and
routes the result. Colors edits stay in the draft until Start validates the
endpoint and saves the settings. A failed write restores the previous config.

Reconcile a controller list once per change. Gamepads returns the disconnected
devices and released controls. The launcher forwards the resulting events to
the gesture, stylus and guest input handlers. GPS notices expire inside
RuntimeNotices when their deadline passes or the game screen closes.
