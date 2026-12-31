<!--
Copyright (C) 2026 PocketHLE Emulator Project
SPDX-License-Identifier: Apache-2.0 OR MIT
-->

# PocketHLE-Reborn detailed guide

PocketHLE-Reborn is a fork of [PocketHLE](https://github.com/j92580498-max/PocketHLE),
the original emulator by j92580498-max. This guide covers the [Reborn fork](README.md).

## Compatibility evidence

> [!IMPORTANT]
> The screenshots in the [project overview](README.md#games-tested) are presentation references. Reproduction notes under [proof](proof/README.md) describe narrower recorded runs, such as Asphalt 4 WVGA and Call of Duty 2's title-screen boot. A screenshot, a compatibility entry or a targeted fix does not establish a full playthrough or current cross-platform compatibility.

Additional compatibility probes and rendering captures are available under [`proof/`](proof), including Asphalt 2 3D, Crazy Taxi, Diamond Twister, Splinter Cell Conviction and other Windows Mobile titles.

The [maintainer's compatibility and test library](docs/COMPATIBILITY.md) records
reported titles by platform. It includes games, demos, benchmarks
and utilities; the catalogue is not a current all-platform certification.

## Status

PocketHLE-Reborn can currently:

* import and unpack Windows Mobile `.CAB` archives;
* restore long filenames and installation paths from `_setup.xml`, or
  from the binary `MSCE` install header older cabinets use instead;
* select the intended game executable instead of helper binaries;
* load native ARM and MIPS PE images and inspect their imports;
* execute ARM code with the Unicorn Engine backend;
* route supported Windows CE API calls through HLE thunks;
* run Explorer and native applications from [extracted ARM Windows CE
  2.11, 3, 4, 5 and 6 filesystems](docs/WINDOWS-CE.md), using supported DLLs
  from the image;
* resolve ordinal imports using bundled tables and [CE image exports](docs/WINCE-RUNTIME.md);
* emulate core windowing, GDI, GAPI, registry, filesystem, timing, input and audio paths;
* present GDI and GAPI software framebuffers, use host OpenGL by default for GLES 1.x with a PocketHLE-Reborn software fallback, and use host OpenGL for GLES 2.0;
* keep supported OpenGL ES frames on the GPU from rendering through desktop presentation, avoiding CPU pixel readback and re-upload;
* run a shared game library with per-game settings on desktop and Android;
* save and restore one experimental snapshot slot per game for supported native ARM and Compact Framework sessions through a shared Desktop/Android engine;
* build Linux, Windows and Android artifacts through GitHub Actions.

The desktop frontend offers fullscreen (F12), screenshots (F10), video
recording (F11), and separate VSync and game FPS settings. Desktop and Android
offer Native, 2×, 3× and 4× internal resolution for supported 3D games.
[Historical hardware profiles](docs/OPTIONS.md#how-cpu-speed-profiles-work)
use Native. The Android frontend offers per-game settings,
orientation controls and on-screen controls. See the [frontend guide](docs/FRONTENDS.md) and
[GPU guide](docs/GPU.md) for platform-specific behavior. The [settings reference](docs/OPTIONS.md)
covers emulator-wide options and entry settings for PocketPC/WinMobile, Gizmondo and Windows CE.

Gizmondo profiles can use host Bluetooth Classic for supported RFCOMM workflows.
GTShell image transfer from Windows to Android is confirmed.

GPU-only presentation applies to compatible GLES frames. GDI composition,
software rendering, capture readback and unsupported sharing configurations
can use CPU pixels. The guest CPU still executes the game logic.

PocketHLE-Reborn is not a full Windows CE emulator. Some games still stop during CRT initialization, dynamic imports, worker-thread setup or unimplemented APIs. A successful boot or first frame does not automatically mean that an entire game is playable from start to finish.

## Architecture

```mermaid
flowchart TD
    CLI["pocket-cli"]
    Desktop["pocket-desktop"]
    Android["pocket-android · Kotlin and JNI"]
    Core["pocket-core · native emulation"]
    Net["pocket-netcf · Compact Framework"]
    Library["pocket-library · import and metadata"]
    Kernel["pocket-kernel · process, GDI and input"]
    CPU["pocket-cpu · ARM and MIPS"]
    WinCE["pocket-winceapi · native WinCE APIs"]
    GLES["pocket-gles · software and GPU rendering"]
    CLI --> Core
    Desktop --> Core
    Android --> Core
    Desktop --> Net
    Android --> Net
    Desktop --> Library
    Android --> Library
    Core --> Kernel
    Core --> CPU
    Core --> WinCE
    WinCE --> GLES
    Net --> Kernel
    Net --> GLES
```

Pocket PC applications with a supported managed entry point launch through
`pocket-netcf` on desktop and Android. It runs managed IL and implements a subset
of Compact Framework services, including Windows Forms and sensors. Managed games
use the same emulation view and OpenGL ES renderer as native games.
See [Compact Framework accelerometer support](docs/FRONTENDS.md#net-compact-framework-games).

When a native game starts:

1. `pocket-cab` extracts the archive and reconstructs its installed files and registry values.
2. `pocket-pe` parses the PE image, sections and imported symbols.
3. `pocket-kernel` maps the image, patches the import address table with HLE thunks and creates the guest process state.
4. `pocket-cpu` executes the guest ARM or MIPS code.
5. `pocket-winceapi` dispatches imported Windows CE calls to Rust handlers for graphics, files, windows, input, registry, timing and audio.
6. The selected frontend displays the framebuffer and forwards host input back to the guest.

## Using

### Import a Windows CE, Pocket PC or Windows Mobile game

Start with the **base game**. You can leave a `.cab` or ZIP compressed.
If you have a Windows setup program, select the original installer. PocketHLE-Reborn
extracts [supported installers](#pocket-pc-installers) without running them.

1. Choose **Import** in the library and select the game file.
2. If several CABs are offered, choose the one for the original handheld.
   **STRONGARM** means ARM and **MIPS4000** means MIPS. This choice refers
   to the game, regardless of which computer or phone you use today.
3. If asked to choose an executable, select the game itself. You can change
   this later with **Switch Launch Executable** in the game's menu.
4. Confirm or edit the name. For a new game, review the processor profile (native ARM),
   orientation and resolution in [Compatibility](docs/FRONTENDS.md#pocketpcwinmobile-compatibility).
   Choose **Confirm** to accept the proposed settings or **Save and open game settings**
   for more options. Launch the game from the **PocketPC/WinMobile** library.

For separate manual or video CABs, see [Manuals and video add-ons](docs/FRONTENDS.md#manuals-and-video-add-ons).

### Pocket PC installers

The Pocket PC importer supports these installer and archive families:

* standalone Windows CE CABs and supported embedded CABs in Windows executables.
* Windows Installer packages (`.msi`) with embedded Pocket PC CABs. Select the MSI
  in **Import** or use `pockethle import game.msi`. If multiple variants are
  available, use the graphical importer to select one. The importer reads the
  embedded cabinets without running Windows Installer actions. External media,
  patches and transforms are unsupported.
* ZIP and RAR bundles containing supported installers, including nested MSI files
  and renamed CABs. A playable guest executable in the outer archive takes
  priority. For multiple distinct CAB variants, choose one in **Import**.
* ZIP self-extracting archives and supported RAR 3 self-extracting archives.
* InstallShield 5 and 6–13 cabinet sets, including supported InstallShield 5
  CabWiz INF layouts without a prebuilt CE CAB. If a set contains a second
  Windows installer instead of a CE CAB, PocketHLE-Reborn can inspect it recursively.
  For **Geopod 1.0**, select the original `Geopod1.0.exe` in **Import**.
* InstallShield PackageForTheWeb (PFTW) executables with an encoded outer
  Microsoft cabinet containing a Windows CE CAB. Select the original Windows
  `.exe` in **Import**. PocketHLE-Reborn extracts the CAB without running Windows
  Setup. Import and reimport were verified with **Harry Putters Crazy Golf v1.0**.
* NSIS installers, including supported solid and legacy bzip2 variants.
* Inno Setup 2.0.11 and 3.0.5 installers with internal zlib payloads.
  Supported 3.0.5 layouts can also supply loose files and a CabWiz INF.
  The importer uses the CEAppMgr cabinet list, when present, to offer the
  packaged CPU variants without running the Windows installer.
* Supported Wise sequential DEFLATE and VISE ESIV installers.
* PocketSetup PS2 and EC2 installers with supported file catalogues.

A VGA or WVGA package label can set the initial Pocket PC resolution.
[Automatic screen detection](docs/FRONTENDS.md#how-the-initial-resolution-is-chosen)
also checks the executable for likely WVGA layouts. Change the resolution
in the game settings or override it with `--screen` for a CLI run.

Support depends on the actual installer variant and its payload. Keep matching
header and volume files together in the archive when the installer uses a set.

For CAB setup DLLs that embed zlib and name compressed assets, PocketHLE-Reborn
streams supported `.cmp` resources to temporary files. It publishes only
complete streams and keeps existing files. Limits are 128 MiB per resource
and 256 MiB of decoded assets per import.

The PocketSetup installer for **Siberian Strike X** includes both **STRONGARM**
and **MIPS4000** CABs. Both have been verified through import.

### Command-line runs

For command-line runs:

```bash
# Inspect a cabinet
pockethle inspect-cab ~/Games/Asphalt4.cab

# Run a cabinet; the launcher extracts and mounts its install directory
pockethle run ~/Games/Asphalt4.cab

# Run with the real ARM CPU backend and capture frames
pockethle run ~/Games/Asphalt4.cab \
  --cpu unicorn \
  --dump-frames-to /tmp/pockethle-frames \
  --max-frames 8

# Inspect or run an extracted executable
pockethle pe-info /tmp/pockethle/Asphalt4.exe
pockethle run /tmp/pockethle/Asphalt4.exe --cpu unicorn
```

The CLI also supports `.exe` and `.zip` inputs. Use `--cpu stub` for trace-only and loader tests; it does not execute real game instructions.


### Steam Deck (Proton)

Use the **Windows archive** (`PocketHLE-Reborn-windows-x86_64.zip`) on Steam Deck.
Add `pockethle-gui.exe` as a non-Steam game, choose **Proton** or
**Proton Experimental** in the shortcut's Compatibility settings, and add this
to its **Launch Options**:

```text
--steam-deck
```

The Deck uses the same executable and update package as Windows; there is no
separate Steam Deck download. The argument selects the Deck controller/settings
profile. For updates, keep the existing Steam shortcut and back up your library
before replacing program files: its data may live inside the Proton prefix.
See the [Steam Deck guide](docs/STEAMDECK.md) for details.

## Build

Use the [build, signing and release guide](docs/BUILD.md) for pinned toolchains,
Linux/Windows prerequisites, Android/WSL2, static media, tests and public signing.
For a prepared source checkout with its dependencies installed:

```sh
cargo build --release --locked -p pocket-desktop
```

The [Steam Deck guide](docs/STEAMDECK.md) covers installation through Proton;
Deck uses the Windows package rather than a separate build. The
[documentation index](docs/README.md) routes settings, controls, graphics,
compatibility and diagnostics to their current owners.

## Library

See [how PocketHLE-Reborn stores data](docs/VFS.md) for the catalogue, settings,
shared folders and files private to each game or device.

On Linux and Windows, the default library uses `Documents/PocketHLE-Reborn`
when available, or the platform data directory. On first use, PocketHLE-Reborn
renames an existing default `PocketHLE` folder if the new folder is absent.
If the rename fails, it keeps using the old path. If both folders already
exist, it opens `PocketHLE-Reborn` and leaves both folders intact.
`POCKETHLE_LIBRARY` still selects a custom path. Android keeps its existing
app-specific `library` directory.

## Roadmap

* complete the remaining CRT and legacy ARM startup paths;
* expand dynamic import and thread/runtime compatibility;
* improve resource, GDI and dialog coverage across more games;
* add broader gamepad, keyboard and touch mapping;
* continue improving audio mixing and host output;
* add reproducible compatibility captures for more titles;
* improve desktop and Android UX and diagnostics.

## Legal notice

PocketHLE-Reborn does not contain or distribute copyrighted Microsoft system DLLs, firmware or game assets. The Windows CE API layer is a clean-room reimplementation based on public API behavior and ordinal data. Users are responsible for the games and archives they provide.
