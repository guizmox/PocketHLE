# Windows CE images

Import an **extracted ARM Windows CE filesystem** to run its original Explorer
or another application. PocketHLE implements the CE APIs; it does not boot the
image's kernel or execute OEM drivers. Raw ROM files (`.bin`, `.nb0`) cannot be
imported this way.

## Import and launch — Desktop and Android

1. Choose **Import** and select the filesystem ZIP.
2. Select its **Windows CE 4, 5 or 6** profile. Choose the actual system version,
   not the minimum version printed in an executable's PE header.
3. Choose **Windows CE desktop** to launch `Windows/explorer.exe`, or
   **Choose another executable**. The list can be filtered by filename or folder.

The first successful Windows CE import shows a one-time introduction on Desktop
and Android, covering the expected ZIP contents, profile and launch target, and
private device storage. It uses the existing first-import assistant without
changing emulation settings.

The entry appears in **Windows CE**, beside the Gizmondo and Pocket PC library
categories. Its menu reuses **Rename**, **Settings**, **Add/Replace Data**,
**Switch Launch Executable** and **Remove**. No separate profile file or device
folder selection is required. Settings lets you correct the CE profile later.

### Expected ZIP contents

The ZIP must contain one filesystem with a `Windows` directory:

```text
Windows/
  coredll.dll
  explorer.exe
  ceshell.dll
  ...other system DLLs, resources, fonts and registry hives...
Program Files/       (if present in the extracted filesystem)
My Documents/        (if present)
...other device files and directories...
```

A containing folder such as `fs/Windows/...` is accepted. PocketHLE locates the
filesystem from `Windows/coredll.dll`; multiple images must be imported separately.
When importing a backup containing an image subtree, only that filesystem is
copied. Old device overlays, game saves and launcher configuration outside it
are not imported.

Keep the complete extracted filesystem, including companion DLLs, fonts and
`boot.hv`, `default.hv`, `user.hv` when supplied. Import validation requires ARM
system metadata and a launchable ARM application; that check alone cannot prove
that a manually trimmed image contains every resource its shell needs.

## Files and isolation

Each import creates a fresh environment, including a second import of the same ZIP:

```text
winceos/<id>/
  game.json
  extracted/          original filesystem, mounted read-only
  saves/fs/           private writable root overlay
  saves/registry.json private device registry
  snapshots/          snapshot slots
```

Applications and children within one environment share its files and registry.
Another imported image has its own overlay, registry and process domain. Global
PocketPC runtime folders and device saves are not mounted into CE environments.
Registry hives seed a new device once; later launches retain its changes and
deletions. Library backup/restore includes these environments.

**Add/Replace Data** writes into the overlay. Choose **Application Folder**,
**My Documents** or **Device Root**, then select the root or browse its
subfolders. ZIP extraction preserves directories. A new
application executable can become the launch target through the existing chooser;
My Documents imports only copy data. This does not run CAB setup programs or
arbitrary desktop installers inside the CE image.

Snapshot commands use the common capture/restore pipeline, including child
processes. The selected CE profile and environment identity participate in
compatibility checks. A snapshot is not a backup of later filesystem changes;
see [snapshot behavior](SNAPSHOTS.md).

## CLI

Import a ZIP or extracted directory into the same catalogue:

```sh
pockethle import image.zip --library /path/to/library --ce-version 6
```

For an advanced direct launch, supply an application inside the image and a
separate private data directory for that image:

```sh
pockethle run /images/ce6/fs/Windows/explorer.exe --cpu unicorn \
  --ce-root /images/ce6/fs --ce-data /devices/ce6 --ce-version 6 --display
```

This runs a multi-application desktop: children share the selected device and may
outlive their launcher. `--app-args` passes a command line to the initial application.
Use a different `--ce-data` directory for each image. Direct CE launches reject
`--rom-dir` and `--module-path` overrides; guest paths come from the selected image.

## Gizmondo SD-card launchers

For a ZIP imported as Gizmondo, an ARM `Autorun.exe` at the archive root
takes priority, followed by one in a top-level directory. The explicit
launch-executable setting still wins. The number of items displayed by an
`Autorun.exe` menu comes from the card's launcher configuration.

An SD-card pack can depend on the original device's system files. WinCE MM
Revolution starts `Windows_CE.exe` from its menu, then reads `LocknLoad.ini`
and requests `\Windows\explorer.exe`. The card pack omits that file. A launch
with the supplied CE4 image mounted separately exercised the Explorer path, and
the card-only test reached the child processes without an Explorer desktop.
The standalone Gizmondo profile has no system-image mount for that executable.

## Connectivity and current limits

Supported WinINet HTTP requests use WinHTTP on Windows or the Java HTTP provider
on Android. This is application-level access to the host connection, not an
emulated network adapter, modem or general TCP/UDP stack. The legacy Winsock
host database supplies local names; it does not provide external DNS or IPv4
sockets. Linux has no built-in WinINet or Bluetooth host provider.

The supplied CE4 and CE6 images contain native NDIS. CE6 also contains an
NE2000 miniport. With an ISA instance configured in a private test profile,
the miniport reaches the CEDDK bus-address translation request for its I/O
ports. This path requires an emulated adapter and interrupt routing before
the native TCP/IP stack can exchange packets with the host. The supplied
CE4 image has no NE2000 miniport, and the CE6 miniport imports
`NdisQueryPacket`, which that CE4 image's NDIS does not export.

Bluetooth Classic/RFCOMM uses the same Windows and Android providers as the other
device profiles, subject to the host hardware permission setting. This does not
guarantee every original CE applet or radio feature. Native property sheets and
connection-wizard pages use the shared dialog implementation. A panel opening is
not evidence of a working radio: no remote peer or successful transfer is
fabricated when the provider is unavailable.

Native folder views, localized desktop names, command bands and RichEdit drawing
use the shared USER/GDI backend. WordPad can edit, save and reopen files in the
private overlay. The original media player uses the shared DirectShow decoder
for audio/video playback, seeking and transport. Media decoding requires the
`video-static` build feature and a supported format. Required native media
classes are registered privately when their original DLL is present.

Internet Explorer and Help use the native MSHTML document engine. The device
defaults fill missing local document associations and browser registry keys
when the image supplies the corresponding DLLs. The shell document site
queues a USER repaint when MSHTML finishes parsing, including when the first
window paint arrived before the document was ready. In the supplied CE6 image,
Internet Explorer renders the logo, background and JScript output of
`file:///Windows/about.htm` without any input. HTTP still requires a supported
provider and configured browser associations.

Native Explorer folder navigation
has been exercised with the supplied CE6 image, including My Device and
My Documents. Its initial view can take several seconds to populate.
Programs menu shortcuts use the icon of their target when it can be resolved
through the guest filesystem. Missing targets and invalid links use the
standard file icon.
Opening Explorer or an application window does not establish
compatibility with every feature of that image. The HLE control panel supplies
the applets listed in [console and control panel](WINCE-METADATA-AND-STORES.md#console-and-control-panel); its System page uses
the selected CE version.

## Implementation references

Image metadata and parsed font faces are shared within the session. Each process
retains its own CPU, windows and GDI objects. Desktop, Android and CLI reuse the
same image adapter, desktop composition, input ownership and child-job cleanup.
An application's visible navigation title strip belongs to that process even
when it lies above its native window bounds. It participates in ordinary window
z-order and input routing, and disappears when hidden or when the process exits.
Classic CE queues repaint on actual invalidations and posted paint messages;
they do not use the legacy PocketPC game paint heartbeat. Timers retain their
normal delivery, and an empty GetMessage call waits without fabricating a paint.
See [WM_PAINT, CE 5](https://learn.microsoft.com/en-us/previous-versions/windows/embedded/aa453891(v=msdn.10)).
Derived frame caches end with their process and are rebuilt after restoration. Host
presentation and checkpoint work are excluded from guest CPU quanta, so a slow
compositor cannot repeatedly preempt a thread before its pending API executes.
Each resumed thread also gets one API dispatch before it can be preempted
again; host dispatch overhead cannot cause a retry loop without guest progress.
Guest timers still use elapsed time.
See [metadata and stores](WINCE-METADATA-AND-STORES.md),
[device services](WINCE-SERVICES.md) and
[WinCE snapshot records](SNAPSHOT-WINCE-FORMAT.md) for the backend contracts.

The shared backend also supplies dialog metrics, image-list overlays and dragging,
legacy object-store queries and bounded Automation strings. These resources use
the same owners on Desktop, Android and CLI, including snapshots. See
[metadata and API contracts](WINCE-METADATA-AND-STORES.md#additional-ce-api-contracts)
for explicit unavailable-provider behavior; importing an image does not implement
all Windows CE services.

### Shell menus and application launch

Owner-drawn menus use the application's `WM_MEASUREITEM` and `WM_DRAWITEM`
handlers, including cascading submenus. Drawing uses temporary memory DCs and
bitmaps; the compositor overlays them without changing application pixels.
Positional insertion accepts the end of a menu, including position zero in an
empty menu. The native shell uses this to build lazy Programs, Favorites and
Documents submenus; failed insertion must not silently discard their contents.
Callbacks retain their owning guest thread and use the shared continuation and
exception cleanup machinery. Their state is included in snapshots.

Shell launching resolves CE shortcuts and registered file associations through
the private VFS and registry. Shortcut reading accepts legacy ANSI text and
BOM-marked UTF-8 links produced by native CE6 recent-document handling. The
latter count UTF-16 units in their length header; decoding preserves character
boundaries and stays within the file. Invalid UTF-8 fails without launching.
Folder requests use a registered native shell
provider when available, otherwise the image's Explorer executable. It never
opens a host application. Native list controls support callback-provided labels
and icons, and file dialogs provide navigation and filter selection.

Image application defaults and embedded type-library registrations are seeded
once into the private device registry. Imported values and later user changes
win. When PWORD is present and `.pwd` has no imported association, its native
document format receives a private WordPad association. Other formats are not
assigned converters by this default. None of these operations writes to the
original filesystem image.

Window metadata has one release path shared by `DestroyWindow` and GUI-thread
termination. It retires child windows, clipboard and drag ownership, controls,
menus, drawing callbacks and their scratch allocations. Live windows owned by
other threads remain intact; terminating a GUI thread does not call its abandoned
guest procedures. This lifetime rule also applies before subsequent snapshots.

Native GUI continuations resume on their owning thread, preserving nested call
order. The active system dialog or tracked menu reserves host input until it
returns, including filtered message peeks. List views emit `NM_CLICK` for a
single tap and `NM_DBLCLK` for a matching second tap; the device's double-tap
timeout is shared with Control Panel. Gesture history is cleared in snapshots.
