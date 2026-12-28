# Documentation

New here? [Choose what to import](../README.md#install--import).

Start here for current behavior. Each subject has one owning guide; link to it
instead of copying settings, build commands or default bindings into another file.
Documentation prose is English. Source identifiers and original product names
retain their spelling.

## User and release guides

| Task | Guide |
| --- | --- |
| Check supported PocketPC/WinMobile installers, including InstallShield PackageForTheWeb | [Installer formats](../README-DETAILED.md#pocket-pc-installers) |
| Install on Steam Deck through Proton | [Steam Deck](STEAMDECK.md) |
| Configure the emulator and individual games | [Settings reference](OPTIONS.md) · [Choose a profile](OPTIONS.md#how-cpu-speed-profiles-work) · [Edit hardware profiles](HW_PROFILES.md) |
| Configure games, controls, touch layouts and the desktop toolbar | [Frontends](FRONTENDS.md) |
| Locate the catalogue, settings, registries, saves and sync data | [VFS and library storage](VFS.md) |
| Run supported managed PocketPC/WinMobile games | [.NET Compact Framework](FRONTENDS.md#net-compact-framework-games) |
| Choose a tested Libretro GLSL preset | [Shader catalogue](COMPATIBLE-SHADERS.md) |
| Find tested titles and reported compatibility | [Compatibility](COMPATIBILITY.md) |
| Import Gizmondo cards/VHDs, use hardware, GTShell and Colors | [Gizmondo](GIZMONDO.md) |
| Import an extracted Windows CE filesystem and launch its desktop | [Windows CE](WINDOWS-CE.md) |
| Build Linux/Windows/Android, sign an APK or publish an update | [Build and release](BUILD.md) |

## Contributor references

| Subject | Owner |
| --- | --- |
| Architecture, ABI/memory/scheduler contracts, CPU optimizations and primary sources | [Architecture](AGENTS.md) |
| Rendering, EGL/NV execution, pixel ownership and pacing | [Graphics](GPU.md) |
| WinCE windows, carets, common controls, bars and callback ownership | [Windows and controls](WINCE-CONTROLS.md) |
| CE loader, process and DLL lifecycle, VFS, native COM and device services | [WinCE image runtime](WINCE-RUNTIME.md) |
| Native AFD and NE2000 experiments | [WinCE network test bench](../repro/ce-network/REPRODUCTION.md) |
| Windows CE 3 ARM MFC object ABI and ownership | [MFC bridge](MFC.md) |
| Snapshot capture, restore pipeline and supported resources | [Snapshot internals](SNAPSHOTS.md) |
| WinCE record IDs, ownership and format evolution | [WinCE snapshot records](SNAPSHOT-WINCE-FORMAT.md) |
| Sources, local patches and upgrade checks for vendored Rust crates | [Vendored crates](../vendor/README.md) |

The root [README](../README.md) is the project overview. Contributors should
start with the [architecture contracts](AGENTS.md). The Android source-directory
[README](../frontends/pocket-android/README.md)
is an entry point to these same guides.

## Tool manuals and evidence

Keep operating instructions beside tools that are distributed or used separately:

- [HARDWARE DIAG](../tools/hardware-diag/README.md): fixture generation, integrated
  suites and optional ARM execution. Individual suite READMEs describe their own
  tests, not alternate emulator settings or build policy.
- [Android ADB backup/rescue](../tools/README-android-adb-backup.txt): standalone
  recovery scripts and their safeguards; this notice also ships with those tools.
- [Input artwork](../frontends/pocket-desktop/assets/input/README.md): skin sources
  and hitbox assets, shared with Android.
- [FFmpeg](../third-party/ffmpeg/README.md) and
  [OpenH264](../third-party/openh264/README.md): source provenance and relinking
  notices. License texts remain with the corresponding dependency.
- [Validation index](testing/README.md), [proof index](../proof/README.md) and
  [validation artifacts](../validation/README.md) distinguish recorded campaigns
  from current instructions.

## Historical records

[Implementation notes](history/IMPLEMENTATION-NOTES.md) retain earlier ABI details,
regressions and investigations with their original anchors. [Validation records](history/VALIDATION.md)
collect old test counts, measurements and superseded delivery handouts.
Current guides take precedence over those snapshots. Do not install an old patch
or recreate a removed setting merely because a historical note mentions it.

## Validation levels

Keep source inspection, isolated/unit tests, backend compilation, complete package/CI
builds, native host-provider tests and physical gameplay/device validation separate.
Preserve binary version, platform, renderer, internal resolution, power state and
workload for performance comparisons. A benchmark or diagnostic PASS is not
exhaustive CPU/API/hardware conformance. Catalogue membership is not a completed
playthrough or a new cross-platform compatibility campaign.
