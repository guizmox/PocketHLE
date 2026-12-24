# Windows CE images

PocketHLE-Reborn runs ARM applications and Explorer from extracted Windows CE
filesystems. The launcher offers profiles for CE 2.11, 3, 4, 5 and 6.
It provides the kernel and API behavior through emulation
and loads selected DLLs from the image. Supply an extracted filesystem to
import. Raw ROM files such as `.bin` and `.nb0` require extraction first.

## Import and launch

**Before importing**, open the ZIP and look for `Windows/coredll.dll`.
Keep the rest of the extracted filesystem together, including DLLs,
resources, fonts and any supplied registry files (`boot.hv`, `default.hv`,
`user.hv` or extracted `default.fdf`). A single enclosing folder is fine.
For the desktop, include `Windows/explorer.exe`. For [local ActSync](FRONTENDS.md#local-actsync),
keep `repllog.exe`, `rapisrv.exe`, `rnaapp.exe` and `uicom.dll` in `Windows/`.
The native dialog also uses `commctrl.dll` and, on CE 6, `udp2tcp.exe`.

1. Choose **Import** and select the ZIP. Import each image separately.
2. Select the CE version of the original device. An app's minimum CE
   version can differ from the version installed on that device.
3. Choose Explorer for the desktop, or select an application to launch
   directly. PocketHLE-Reborn suggests Explorer when available.
4. Open the entry in **Windows CE**. To change the startup program, use
   **Switch Launch Executable**. To change the CE profile, open the entry’s
   settings and choose **Device Identity → Windows CE profile**.

If import succeeds but the desktop fails to open, check that you kept
Explorer's companion files. Import validates the image and launch target
but cannot check every file an application might need. For a larger backup,
the importer uses the filesystem subtree.

On CE 2.11 and 3, the shell and shortcut setup respect the registry's
Programs path. Otherwise they use `\Windows\Programs`, or an existing
`\Windows\Start Menu\Programs` if it is the only one. When neither exists,
the device can seed the former once from valid shortcuts in `\Windows`.
The original image stays read-only.

## Files and isolation

See [library storage](VFS.md) for the device files and writable overlay.

Explorer receives directory notifications for guest file creation, copying,
renaming and deletion. Changes made directly on the host may need **Refresh**.
Wait for a copy to finish or cancel it before taking a device snapshot.

Each import creates a separate device, even when it uses the same ZIP.
Applications and their children share that device's overlay and registry.
The image's hives seed a new device on its first launch. A supported flat
`default.fdf` can seed a device with no hives. PocketHLE-Reborn logs a warning and
continues with defaults when it encounters an unrecognized flat registry format.
Later edits and deletions persist. Library backups include the device's files.

**Add/Replace Data** lets you select **Application Folder**, **My Documents**
or **Device Root**, then select that folder or browse its subfolders.
When extracting a ZIP, the importer preserves its internal directory structure.
The launch-target chooser can select an executable copied into the application
folder or device root.
My Documents imports copy data. Use the launcher workflow above to choose
the app to run. Add/Replace Data performs file import, with no installer
execution.

Device snapshots include supported state from child processes and are
checked against the image and device profile. If the saved `ws2.dll` or
`btd.dll` ordinal mappings differ, start the image normally and create a
new snapshot. Use library backup for persistent device files.
[Snapshot behavior](SNAPSHOTS.md)

## CLI

Import a ZIP or an extracted directory into the library.

```sh
pockethle import image.zip --library /path/to/library --ce-version 6
```

For a CE 2.11 image, use `--ce-version 2.11`. For CE 3, use `--ce-version 3`.

For direct launch, give an executable inside the image and a distinct
writable data directory outside it.

```sh
pockethle run /images/ce6/fs/Windows/explorer.exe --cpu unicorn \
  --ce-root /images/ce6/fs --ce-data /devices/ce6 --ce-version 6 --display
```

`--app-args` passes the command line to the initial application. Children
may outlive their launcher. Direct CE launch uses the image's filesystem
and rejects `--rom-dir` and `--module-path`.

## Desktop, applications and connectivity

The guest desktop uses the host keyboard and pointer. See
[frontend input and host buttons](FRONTENDS.md#android-controls) and
[per-entry presentation filters](OPTIONS.md#presentation-filter).

Explorer resolves folder views, shortcuts and icons through the device
filesystem. Large folders show a scrollbar within the work area.

Some CE images use the compact Explorer taskbar with one full-width button.
Use the stacked-windows icon at the far right to switch to another application.

On CE 2.11 and 3, start Explorer first and open Pocket Internet Explorer
from the guest shell. The launcher can exit without a window if the shell
service is absent. The native shell and browser need intact COM servers
and registry data. Creating a missing Desktop folder alone cannot repair
an incomplete extraction.

On later images, Internet Explorer and Help can use MSHTML/URLMON.
The recorded CE6 test renders `file:///Windows/about.htm` with its
logo, background and script output. WordPad saves to the private overlay.
Native media playback uses the shared decoder and needs a build with
`video-static` plus a supported format.

WinINet carries application HTTP and HTTPS through Windows WinHTTP or the
Android Java provider. The stock Linux frontend has no WinINet HTTP provider.
Internet Explorer uses the supplied browser engine to
render pages, so site compatibility depends on the image as well as the host
connection. When the image supplies MSHTML, SHDOCVW and URLMON, PocketHLE-Reborn
fills missing HTTP and HTTPS document-view registrations in the private
registry and preserves existing values.

Asynchronous WinINet sends can overlap. PocketHLE-Reborn delivers completion
callbacks on the thread that sent each request, even if another thread
opened its handle. The guest application controls how many requests it
starts. On Windows, WinHTTP can negotiate HTTP/2 for HTTPS GET and HEAD
requests that specify HTTP/1.1 and have no body or connection-specific
headers. HTTP/1.1 remains available when HTTP/2 is unavailable. Android
uses the system HTTP transport.

The WinINet cache holds up to 32 small HTTP or HTTPS images per process.
Each entry is private to the session that requested it. A direct, successful
GET needs an image content type, a known length of 1–65,536 bytes and a
positive `Cache-Control: max-age`. Entries expire within one hour. Responses
with `no-store`, `no-cache`, `Vary` or `Set-Cookie` bypass the cache, as do
reloads and conditional requests.

Reading an image in chunks is supported. Only complete responses are reused.
If concurrent reads exhaust the 1 MiB temporary buffer budget, further
downloads continue without caching. Snapshots retain the unread bytes of
open requests and reopen sessions with a cold cache.

Bluetooth Classic/RFCOMM depends on the platform provider and its permissions.
The Winsock 2 emulation resolves hostnames to IPv4 addresses through the host
resolver and supports IPv4 UDP sockets, including the datagram traffic used
by game server browsers. Native AFD and NE2000 experiments require explicit
opt-in and a compatible image.
[Network capabilities and test setup](../repro/ce-network/REPRODUCTION.md)

Use the [Gizmondo guide](GIZMONDO.md) for SD-card launchers and the
[WinCE runtime guide](WINCE-RUNTIME.md) for implementation and API limits.
