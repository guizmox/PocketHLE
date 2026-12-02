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
**My Documents** or **Device Root**. ZIP extraction preserves directories. A new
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

## Implementation references

Image metadata and parsed font faces are shared within the session. Each process
retains its own CPU, windows and GDI objects. Desktop, Android and CLI reuse the
same image adapter, desktop composition, input ownership and child-job cleanup.
Derived frame caches end with their process and are rebuilt after restoration.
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
Callbacks retain their owning guest thread and use the shared continuation and
exception cleanup machinery. Their state is included in snapshots.

Shell launching resolves CE shortcuts and registered file associations through
the private VFS and registry. Folder requests use a registered native shell
provider when available, otherwise the image's Explorer executable. It never
opens a host application. Native list controls support callback-provided labels
and icons, and file dialogs provide navigation and filter selection.

Image application defaults and embedded type-library registrations are seeded
once into the private device registry. Imported values and later user changes
win. None of these operations writes to the original filesystem image.
