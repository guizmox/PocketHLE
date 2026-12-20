# PocketHLE-Reborn Android frontend

The app and Rust JNI bridge are built together for arm64-v8a only,
using Unicorn and static FFmpeg. This directory is the app source, not a second
owner of settings or build policy.

- [Build, WSL2, APK packaging and signing](../../docs/BUILD.md#android)
- [All emulator and per-game options](../../docs/OPTIONS.md)
- [Settings workflows, touch layouts and automatic display fitting](../../docs/FRONTENDS.md)
- [Local ActSync for GTShell and Windows CE](../../docs/FRONTENDS.md#local-actsync)
- [Rendering, filters and per-game GPU profiles](../../docs/GPU.md)
- [Gizmondo services, shell profiles and Colors](../../docs/GIZMONDO.md)

From the repository root after installing the documented prerequisites:

```sh
bash tools/build-android-native.sh 4
bash tools/build-android-apk.sh
```

The local debug APK is
`app/build/outputs/apk/debug/app-debug.apk` relative to this directory. Keep JNI
libraries and Kotlin/resources from the same revision. Packaging checks do not
replace physical GPS, camera, Bluetooth or gameplay validation.

## Experimental snapshots

The upper-left **S** and upper-right **L** quarter-circle controls save/restore
one slot per game. They belong to the physical app window, respect cutouts,
and share the Menu and Full buttons’ palette. FPS/IPS stay within the displayed guest image.
Success shows the slot timestamp. An empty restore slot does nothing. Failures
use the existing diagnostic dialog. Both GUIs share the `pocket-session` capture,
verified-restore and storage coordinator, plus the native/managed codecs and GPU
reconstruction. See [Snapshot internals](../../docs/SNAPSHOTS.md).
