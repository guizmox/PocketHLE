# Build, signing and releases

Build from a source checkout, using **Rust 1.90.0** as in CI. Runtime settings
belong to [Frontends](FRONTENDS.md), renderer policy to [Graphics](GPU.md), and
Deck installation to [Steam Deck](STEAMDECK.md). Do not apply historical delivery
instructions to a current checkout.

- [Architecture and contributor guidance](AGENTS.md)
- [Linux desktop](#linux-desktop)
- [Windows desktop](#windows-desktop)
- [Android / WSL2](#android)
- [Android release signing](#android-release-signing)
- [Validation](#validation)
- [Release checks and publishing](#release-checks)

## Linux desktop

```bash
# Use Rust 1.90.0, matching the CI checks
rustup toolchain install 1.90.0
rustup override set 1.90.0

# Native dependencies for the desktop frontend
sudo apt install -y cmake build-essential pkg-config libclang-dev \
  libgtk-3-dev libxkbcommon-dev libwayland-dev libx11-dev libxcb1-dev \
  libxrandr-dev libxinerama-dev libxi-dev libxcursor-dev \
  libxdamage-dev libxext-dev libxfixes-dev libxss-dev libasound2-dev libssl-dev clang lld python3

# Prepare the default static video dependency
bash tools/build-ffmpeg.sh x86_64-unknown-linux-gnu 4

# Build and test the workspace
cargo build --release --locked --workspace
cargo test --locked --workspace -- --test-threads=1 --skip compressed_recording_writes_mp4_through_native_ffmpeg
python3 tools/check-workspace.py
python3 tools/tests/test_quality_checks.py
```

The CLI and Desktop builds enable Unicorn by default.

If `glib-sys` reports missing `glib-2.0.pc`, install `pkg-config libgtk-3-dev`.
GTK is retained by the native startup-error/help fallback; library file pickers
are launcher-owned. Do not disable GPU or CPU features to hide a missing dependency. For an Android-only build, use the Android scripts in [the Android section](#android),
which select `pocket-android-jni` rather than the desktop workspace.

The binaries are written to `target/release/`:

* `pockethle` — command-line frontend;
* `pockethle-gui` — desktop launcher.


## Windows desktop

Install Rust's x86_64 MSVC toolchain, Visual Studio C++ Build Tools (VS 2019
16.8 or newer), CMake and MSYS2. In an MSYS2 MSYS terminal, install the utilities
used by the static media build:

```sh
pacman -S --needed make diffutils pkgconf
```

From PowerShell at the repository root:

```powershell
rustup toolchain install 1.90.0 --profile minimal
rustup override set 1.90.0
powershell -ExecutionPolicy Bypass -File tools/build-ffmpeg.ps1 -Jobs 4
cargo build --release --locked -p pocket-cli
cargo build --release --locked -p pocket-desktop
```

`tools/build-ffmpeg.ps1` initializes the x64 MSVC environment when needed; its
`-MsysRoot` argument selects a non-default MSYS2 installation. The output is
`target/release/pockethle.exe` and `pockethle-gui.exe`, unless `CARGO_TARGET_DIR`
selects another directory (CI uses `target/cargo`). No FFmpeg/OpenH264 DLL is
required. Windows/Proton use the same package, with `--steam-deck` selecting the
runtime Deck profile; there is no second Deck build.

## Android

### Linux / WSL2 prerequisites and packaging

Use a **Linux SDK/NDK in WSL2**, with Linux Java and Rust. Do not combine a Windows
NDK with Linux cargo. Initial installation requires network access. The scripts
download pinned Gradle and FFmpeg versions when absent and verify their hashes.
FFmpeg is linked statically; no ffmpeg.exe or DLL needs to be copied.

From Windows CMD, enter WSL2:

```cmd
wsl
```

In WSL2, change to the source root, for example
`cd /mnt/c/Users/YOUR_NAME/Documents/PocketHLE`. A copy in WSL2's Linux filesystem
can improve build performance.

Install prerequisites once:

```bash
sudo apt-get update
sudo apt-get install -y build-essential cmake pkg-config curl unzip python3 openjdk-17-jdk
```

Install Rust using rustup if necessary: https://rustup.rs/.
Install the Android **Linux** command-line tools from
https://developer.android.com/studio#command-line-tools-only under
`$HOME/Android/Sdk/cmdline-tools/latest/`, with `bin/sdkmanager` directly inside it.

```bash
export JAVA_HOME=/usr/lib/jvm/java-17-openjdk-amd64
export ANDROID_HOME="$HOME/Android/Sdk"
export ANDROID_NDK_HOME="$ANDROID_HOME/ndk/28.2.13676358"
export PATH="$JAVA_HOME/bin:$ANDROID_HOME/cmdline-tools/latest/bin:$ANDROID_HOME/platform-tools:$PATH"
sdkmanager --licenses
sdkmanager 'platform-tools' 'platforms;android-35' 'build-tools;35.0.0' 'ndk;28.2.13676358'
rustup toolchain install 1.90.0 --profile minimal
rustup override set 1.90.0
cargo install cargo-ndk --version 3.5.4 --locked
```

For subsequent builds:

```bash
export JAVA_HOME=/usr/lib/jvm/java-17-openjdk-amd64
export ANDROID_HOME="$HOME/Android/Sdk"
export ANDROID_NDK_HOME="$ANDROID_HOME/ndk/28.2.13676358"
export PATH="$JAVA_HOME/bin:$ANDROID_HOME/platform-tools:$PATH"
bash tools/build-android-native.sh 4
bash tools/build-android-apk.sh
```

The first script builds FFmpeg and the Rust bridge for **arm64-v8a**. The APK
requires a 64-bit ARM Android system. The second script checks the debug APK signature
and 16 KiB alignment. Versions: AGP 8.7.3, Gradle 8.10.2, Kotlin 2.1.21,
SDK 35, Build Tools 35.0.0, NDK r28c. Minimum Android version is 7.0 (API 24);
targetSdk remains 34. `4` sets the FFmpeg build's parallel job count.

Both Android workflows cache Gradle dependencies through `actions/setup-java`.
If Gradle reports a temporary download failure such as HTTP 429, GitHub Actions
retries the Gradle invocation after 30 seconds and then 90 seconds. Native
compilation runs once. Local builds and ordinary compilation or unit test
failures do not trigger this retry loop.

Output:

```text
frontends/pocket-android/app/build/outputs/apk/debug/app-debug.apk
```

Missing native libraries or invalid ABI/alignment/JIT checks fail the build.
Without Unicorn, game launch fails explicitly; it does not fall back to a
trace-only CPU.

The native build records a fingerprint of JNI and Rust sources, embedded data,
local dependency patches, build configuration and the FFmpeg source archive.
After changing these inputs or upgrading from the previous fingerprint format,
run `bash tools/build-android-native.sh 4` before rebuilding the APK.
Changes under `frontends/shared-assets/shaders` only require repackaging.
Changes under `frontends/shared-assets/essentials` also require a native
rebuild because preset copies and complete pack exports use embedded sources.

Run `python3 tools/tests/test_android_assets.py` without an SDK to check asset
ownership, notice consistency and the validation logic using synthetic APKs.
To check an actual package, run `python3 tools/check-android-apk.py PATH_TO_APK`.
The packaging script runs this automatically before copying the APK. It checks
the arm64 bridge, shader inputs, controller and keyboard resources, default
bindings and notices. Signing and alignment checks remain separate.

With a phone accessible through adb:

```bash
adb install -r frontends/pocket-android/app/build/outputs/apk/debug/app-debug.apk
adb logcat -s PocketHLE
```

Windows adb can install an APK copied out of WSL2. PocketHLE-Reborn automatically logs missing APIs
in the library's `pockethle-unimplemented.log`. The manual Android workflow and the main CI workflow
share the [Android native build action](../.github/actions/build-android-native/action.yml)
and the APK packaging script. Both use the SDK and NDK paths set by the shared
action. See [Android release signing](#android-release-signing) for the local debug,
pull request and public release policies.


### Static media and distribution

FFmpeg is built without GPL/nonfree components under LGPL 2.1+ terms. xBRZ is
GPL-3.0-only as on PC. License texts are included in assets. SMAA shaders and lookup
tables retain their MIT license. Public APK distribution must include the source
and reconstruction/relinking materials required by these licenses.

Desktop builds add static OpenH264 and AAC encoding for MP4 recording; Android
uses the decoder-only configuration. Source provenance and redistribution notices
remain alongside [FFmpeg](../third-party/ffmpeg/README.md) and
[OpenH264](../third-party/openh264/README.md). Preserve the corresponding sources,
licenses and reconstruction/relinking materials when distributing binaries.

## Android release signing

For public releases use one permanent release key. On Windows, run
`tools/setup-android-signing.bat` with its PowerShell companion beside it. Java
`keytool` is required; the helper can discover Android Studio's Java or a suitable
JDK. The generated key and secret-value files live under
`%USERPROFILE%/.pockethle/android-signing/`. Back up that entire directory privately,
outside Git. Never regenerate a key already used for a published application.

Configure these four repository Actions secrets with the values produced by the
helper; it guides clipboard entry but does not upload or verify GitHub secrets:

- `POCKETHLE_KEYSTORE_BASE64`
- `POCKETHLE_KEYSTORE_PASSWORD`
- `POCKETHLE_KEY_ALIAS`
- `POCKETHLE_KEY_PASSWORD`

The helper reuses a complete signing directory and rejects an incomplete one
without replacing it. CI restores the keystore with
`tools/prepare-android-signing.sh`; public push/manual builds fail when the
required secrets are absent. PR checks may produce explicitly unsigned APKs;
do not publish those files. See the workflows and script guards for exact modes.

Local builds remain debug by default and retain `~/.android/debug.keystore`.
A different signing key cannot update an existing installation in place. Before
an intentional uninstall/reinstall, back up the complete library outside the
application/prefix, then restore it after installation. Losing or replacing a
release key is not a normal update procedure. No secret belongs in a patch,
repository, documentation attachment or public artifact.

## Validation

For a host-only regression pass without SDL, GTK or a native CPU backend,
run the following from the workspace root.

```sh
cargo test --locked --workspace --exclude pocket-desktop --no-default-features --lib --bins --tests --no-fail-fast -- --test-threads=1
```

With the Desktop prerequisites installed, remove `--exclude pocket-desktop`.
This covers the JNI crate on the build host. Android ABI checks and actual
device launches require the Android toolchain. Use the full build below
when changing native code, audio devices or CPU execution.

After source changes, run the appropriate checks with the pinned toolchain:

```sh
cargo +1.90.0 fmt --all -- --check
cargo test --locked --workspace -- --test-threads=1 --skip compressed_recording_writes_mp4_through_native_ffmpeg
python3 tools/check-workspace.py
python3 tools/tests/test_quality_checks.py
```

Use Python 3.11 or later for the workspace checks. They verify version inheritance,
lockfile entries, dependency boundaries and the snapshot record table. After a
dependency change, use `python3 tools/check-workspace.py --print-table` to refresh
the table in [AGENTS.md](AGENTS.md). Keep record IDs, versions, defaults and names
in [the snapshot guide](SNAPSHOT-WINCE-FORMAT.md) aligned with `KernelSnapshot`.

Native dependencies and the static media prefix are required for the workspace
build/tests. Android packaging runs its unit/resource/ABI/signature/alignment
checks through `tools/build-android-apk.sh`. Gradle reads the version from
`[workspace.package]`. Packaging uses `aapt` to validate the application ID and
version code and names the APK using its embedded version. These are distinct from testing an
installed app on physical Windows/Deck/Android hardware.

The Linux `cargo test` job runs the workspace tests sequentially. Cargo builds
the test binaries directly. This job keeps release assertion and overflow
settings with optimization level 1, 16 codegen units, no LTO and no debug
symbols. It caches the installed FFmpeg and OpenH264 libraries by build script
and source archive. Release artifact jobs still use the full release profile.

The Linux Clippy job on pull requests compares the workspace against the PR
base using Rust 1.90.0. It fails on new Clippy warning occurrences in
`crates/` and `frontends/`. Line shifts and repeated reports for the same
source location are ignored by the comparison. A push compares against the revision before
the entire push. New warnings are advisory there. If that baseline is unavailable,
the job reports the fallback and runs Clippy on the current revision, as on first
pushes and manual runs. Pull requests require a working baseline. Failed builds
of the current revision and incomplete comparison logs fail the job.

The Markdown job checks local links, images and anchors in all guides,
including vendored documentation. Run it from the repository root in a
Python 3.10+ virtual environment.

```sh
python -m pip install -r tools/requirements-markdown-links.txt
python tools/check-markdown-links.py
```

### Focused regression checks

Start with the [source map](AGENTS.md#where-to-trace-a-regression). From the
workspace root, run the group for the path you changed. Check the names and
the number of passing tests in each group. A filter that matches zero tests
can exit successfully.

```sh
# Launcher choices, filters and return from a game
python3 tools/check-jni.py
python3 tools/tests/test_frontend_parity.py
cargo test --locked -p pocket-desktop --bin pockethle-gui -- --test-threads=1 library_view:: frontend_choices:: launcher_return_tests::

# Concurrent writers, interrupted moves, reopening and retry
cargo test --locked -p pocket-library --lib -- --test-threads=1 import_review::tests:: persistence_tests:: snapshot_slot_is_optional

# Guest window transitions, including cold restore
cargo test --locked -p pocket-winceapi --lib -- --test-threads=1 nested_modal_ explicit_non_tabstop_focus modal_return_preserves pocket_pc_two_minimize taskbar_switch_raises first_show_activates

# EGL storage and the full ARM session fixture
cargo test --locked -p pocket-winceapi --lib -- --test-threads=1 gles::egl_config:: gles::snapshot:: gles::multisample_tests::
cargo test --locked -p pocket-core --features unicorn --lib -- --test-threads=1 snapshot::v092:: frozen_wince12_process
```

For the import race, expect exactly one winner. After reopening, the
installed bytes must belong to that writer. If recovery fails, compare
the catalogue, manifest, save and snapshot slot before retrying on a fresh
copy. Reverting source code cannot undo a write to an installation.

On Linux, run the separate Mesa group to exercise the ignored GPU paths.
The launcher checks seven renderer cases and the Intel EGL round trip in
separate test binaries. Inspect both logs in `target/hardware-diag/`.

```sh
python3 tools/hardware-diag/tests/test_runner.py
EGL_PLATFORM=surfaceless LIBGL_ALWAYS_SOFTWARE=1 GALLIUM_DRIVER=llvmpipe \
  python3 tools/hardware-diag/run.py --only mesa
```

For a rollback rehearsal, use a disposable worktree and a temporary library.
Record both revisions and keep a snapshot from each. Follow the
[cross-reader procedure](SNAPSHOTS.md#full-arm-session-compatibility-fixture)
in both directions. Check that the restored guest reaches exit code 42.
Record device-only tests separately from host checks.

### Display shader checks

On Linux with EGL, desktop OpenGL and OpenGL ES 3, run the presenter tests
from the repository root. Set `POCKET_GLSL_SHADERS` to the extracted
[Libretro pack](../examples/shaders/README.md#presets-to-try) directory
containing `nearest.glslp` to include the external preset cases. Without it
the tests use the repository examples and PocketHLE-Reborn Essentials.

```sh
cargo test --locked -p pocket-desktop --no-default-features --features unicorn \
  --bin pockethle-gui reconstruction::native_tests -- --ignored --skip benchmark --test-threads=1
```

For the full [catalogue](COMPATIBLE-SHADERS.md), copy the additional
descriptors beside `stock.glsl` as described there. Set `POCKET_GLSL_SHADERS`
to that directory and `POCKET_SHADER_CATALOGUE=1`, then repeat the command.
The presenter imports and draws the Desktop entries on GL and the ES subset
on GLES. This host test does not run the Android UI or benchmark the presets.

On Desktop, exit game A, select B without starting it, and open Shaders.
Check the title, change the shader, save and verify that only B changed.

For a manual check on each frontend, select the same preset on two games
and open **Tune Shader** during play. Check that the game keeps moving,
**Original** preserves the filter and **Defaults** can be cancelled. Save
different values, reopen each game and check the values. Save one as a new
preset and export it. Remove the original. Verify the copy still works and
its defaults match the saved values after import on the other platform.
Both games should show **Off** and
retain their own filters. See [shader controls](OPTIONS.md#shaders).

For a material pack, use [ChicaneBlue](../examples/shaders/README.md#game-specific-graphics-packs)
on the matching entry and check that another game does not list it. Restart
with a pack and a preset selected, then restore a snapshot and wait for a new draw.
Check that **Original** keeps the pack. Remove the pack and restart. Verify the
original material and the saved preset, slider values and filter.
Repeat with **ChicaneDuo** and verify the blue car and brighter road.
With **ChicaneGloss**, check the orange paint and dark asphalt. Edit a copy
and raise the boost, lower the threshold and reopen the saved copy.
Check that zero intensity removes the highlight and tint together.
In the Desktop inspector, capture thumbnails, edit a copy and remove the road
rule. Save under a new name and verify the car alone changes after restart.
With packs off at launch, use **Tune material** on a draft entry. Toggle
**Original**, cancel, then apply a new hue. Check that the display shader
stays active and that reopening the created pack restores the hue.
Export the car and road PNGs. Replace both with distinct 4× test patterns
and restart. Verify the wheels and scenery are unchanged. Restore a snapshot,
wait for a redraw and re-export the originals. Check alpha and pixel identity.
Remove one replacement from a copy and verify the other survives restart.
Export the two-image pack with a tuned two-pass preset using **Export
complete pack…**. Import on Android, select both entries and restart. Check
both patterns and the preset defaults. Export back to a clean Desktop library.
Import twice and verify the second attempt leaves the first copy intact.

For GLES 2.0, [enable upload capture](OPTIONS.md#material-inspector-desktop)
before launching Electopia without a pack. Highlight the sand and check that
the original returns after four seconds. Use **Edit original colors** and
**Water tint**. In **Tune material**, drag a slider, toggle **Original**
and cancel. Repeat with a 2× PNG and apply. Check that the exported PNG
keeps its full dimensions and alpha. Restart with capture off. Inspect the
beach near and far, then reimport a ZIP and check colors are not applied twice. Disable the pack and restart. Run the native checks on Linux with EGL.

```sh
cargo test --locked -p pocket-gles --lib gpu::pack::tests -- --include-ignored --test-threads=1
cargo test --locked -p pocket-winceapi --lib gles2:: -- --include-ignored --test-threads=1
```

### Android rescue backup checks

Run these commands from the repository root on Linux with Python 3.9+, Bash,
zip, unzip, tar and jq. The tests use a simulated ADB device in a temporary
directory. No phone, Android SDK or commercial game is needed.

```sh
bash tools/package-android-adb-backup.sh
python3 tools/tests/test_android_backup.py
python3 tools/tests/check_android_restore.py
```

The last command needs Cargo. On Windows run
`python tools/tests/check_android_restore.py` with Windows PowerShell 5.1.
It exercises direct pull on Windows, direct pull and the tar fallback on Linux.
The Rust test checks all three restore modes, rejection of duplicate game IDs,
separate Flash storage for alternative builds, legacy save bytes and a second
export and restore through the native library. It does not cover USB access,
device permissions or actual gameplay.

### Hardware diagnostic checks

The HARDWARE DIAG job builds the guest fixtures, publishes the integrated diagnostic and [Gizmondo and PocketPC benchmark](../tools/hardware-diag/README.md#performance-benchmark) ZIPs,
runs both `pocket-core` integration suites, and checks the vendored Unicorn
memory layout, allocator, hooks and translation blocks. Reproduce these checks
on Linux with Clang, LLD, CMake, libclang, a C compiler and Rust 1.90.0:

```sh
python3 tools/test-unicorn-flatview-gap.py
python3 tools/test-unicorn-ram-offset.py
python3 tools/hardware-diag/run.py --only native
python3 tools/hardware-diag/build.py
python3 tools/hardware-diag/run.py --only arm
python3 tools/tests/run-unicorn.py
```

The [controlled ARM checks](../tools/hardware-diag/README.md#controlled-arm-smoke-tests)
use a separate Python environment. The Linux test job also runs the
[desktop and Android runners](../tools/hardware-diag/README.md#desktop-and-android-runner-tests)
with their private RAM and VFS fixtures. Named test filters must report a pass
for every selected case, even if other tests also match.

For focused storage and memory checks, run
`python3 tools/run-storage-memory-tests.py --repeat 3 --guest`.
The first pass runs both kernel and WinCE API library suites. Each additional
pass repeats the kernel diagnostics. The optional `--guest` step builds the
RAM, VFS and timing fixtures once and runs the five ARM tests in `ram_guest`.
Use `--logs DIR` to keep separate logs for each invocation.

The fixture-dependent `arm-diagnostics` feature enables Unicorn. Generate the
fixtures before selecting it for `pocket-core`, `pocket-desktop` or
`pocket-android-jni`. Ordinary CPU and API unit tests run independently.
Use disposable fixtures for quota and lifecycle tests.

For the optional native RAPI tests, set `POCKETHLE_TEST_IMAGES` to a directory
with extracted `ce2/` (2.11), `ce4/`, `ce6/` and `gtshell/` profiles. Each needs its own
`repllog.exe`, `rapisrv.exe`, `rnaapp.exe` and `uicom.dll` in `Windows/`. The CE images also need `Windows/explorer.exe` and
the shell needs `Flash Disk2/GTShell.exe`. Run
`cargo test --locked -p pocket-core --features unicorn --test rapi -- --ignored`.
The tests use temporary writable layers and a local in-memory transport.
They verify pairing and file transfers, then edit guest database records and
check exported contacts, events, tasks, mail, automatic deletion propagation and reconnection.
The core tests also restore a snapshot with open PIM cursors, a recurring
appointment and a multipart message.

To test the native status dialog, add the CE 3 filesystem under `ce3/`.
Include the original dialog resources and `commctrl.dll` for each image,
plus `udp2tcp.exe` for CE 6. Run
`cargo test --locked -p pocket-session --features snapshots --test service -- --ignored`.
The tests click **Sync Now** and **Disconnect** on the English 640×480
desktops and over GTShell at 320×240, then check that focus returns.
Check the final dialog text manually before disconnecting. It should show
the device is up to date after a successful sync.

For the GTShell backup test, include `backup.exe` and `default.hv` in
`gtshell/Windows/`. Run
`cargo test --locked -p pocket-session --features snapshots --lib rom_backup_preserves_contacts -- --ignored`.
[HARDWARE DIAG guide](../tools/hardware-diag/README.md) ·
[Historical validation](history/VALIDATION.md)

### Guest smoke commands

Use the release CLI built with Unicorn. Supply the guest executable and
the original game installation where required.

```sh
# CeGCC smoke test — expect zero "unimplemented call" warnings
./target/release/pockethle -v run hello.exe --cpu unicorn --max-slices 5000 \
  --key 3:enter --dump-frames-to /tmp/hello-frames --max-frames 6

# A GLES game, with the message cap lifted
./target/release/pockethle -v run /tmp/cod2-install/cod2_gles.exe \
  --rom-dir /tmp/cod2-install \
  --module-path '\Program Files\COD2\cod2_gles.exe' \
  --key 1:enter --key 2:enter --key 3:enter \
  --message-budget 0 \
  --dump-frames-to /tmp/cod2-unlimited --max-frames 40 \
  --max-slices 40000000
```

## Release checks

The desktop launcher (Windows/Linux and the runtime Steam Deck profile) and
Android catalogue check the latest published stable release of
`guizmox/PocketHLE-Reborn` at startup, falling back to `guizmox/PocketHLE` if the renamed repository does not provide a release. They use the public GitHub Releases API,
not Actions artifacts or commits. No GitHub account/token is required.

Checks run off the UI thread, with network timeouts and a 1 MiB response cap.
No release, invalid data, API rate limits and offline/TLS failures are silent.
HTTPS certificate validation remains enabled. Desktop supports environment
proxies and system certificate roots, retaining public roots for Proton hosts
whose Windows store is empty. No game/catalogue data is sent or modified.

Only a strictly newer semantic version is offered. Tags use `v0.3.3` or
`0.3.3`; drafts, prereleases and non-version tags are ignored. Build metadata
does not change precedence. Desktop compares the workspace Cargo version.
Android's generated `BuildConfig.UPDATE_VERSION` and displayed `versionName`
both read that same version from the root Cargo.toml. `versionCode` is a separate
monotonically increasing Android package number; it must also increase for a
new distributed APK.

On desktop, the prompt waits until the catalogue is available, outside imports,
gameplay and other launch prompts. Download (Enter or South) opens the system
browser. Later (Escape or North) dismisses the prompt for this launch.
The UI shows the active controller's reported labels, including on Deck. Android uses a dismissible catalogue Snackbar
with Download, deferred until the activity is resumed and imports are finished.
Activity recreation reuses the process result instead of starting more requests.

The matching release asset is selected when unique:

| Edition | Release asset |
| --- | --- |
| Windows PC and Windows under Proton with --steam-deck | Windows ZIP |
| Linux, either launch profile | Linux ZIP or tar.gz |
| Android | APK |

Absent or ambiguous assets open that release's page. Download URLs must belong
to this repository's GitHub release downloads. There is no background package
download, automatic installation, EXE replacement or APK installation request.

### Publishing an update

1. Increase `[workspace.package].version` in root Cargo.toml and refresh the
   workspace-package versions in Cargo.lock without upgrading unrelated dependencies.
   Every workspace crate, including `pocket-netcf`, inherits this release version.
   For Android distribution also increase `versionCode`; `versionName` and
   `BuildConfig.UPDATE_VERSION` derive from the root Cargo version.
2. Build and validate the packages from that commit with CI.
3. Publish a stable GitHub Release with the matching tag, for example `v0.3.3`.
   Attach the Windows and Linux packages and the Android APK as
   release assets. Actions artifacts alone do not trigger a release notification.

The checker does not publish releases or change repository settings. An installed
version must not offer an equal-version tag as an update. The published release
set is external state; this guide does not assert which tag is currently deployed.

### Release-check validation

Rust and Android share `crates/pocket-library/tests/data/releases.json`, covering
version and asset cases. Rust also tests platform selection and Linux package
formats. Android runs its JUnit cases in `tools/build-android-apk.sh` before APK
assembly; the normal CI already invokes that script. Full native packaging and
physical-device/browser interaction remain checks for the target builds.
