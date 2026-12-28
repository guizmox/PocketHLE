# Settings and options

This is the reference for settings exposed by the Desktop and Android interfaces.
It covers emulator defaults and settings for individual PocketPC, Gizmondo and
Windows CE entries.
For one game, open its menu and choose **Settings**. For defaults, choose
[Emulator](#emulator-options) or open **Platforms** and select
[PocketPC](#global-pocketpc-options) or
[Gizmondo](#global-gizmondo-options). To change a GTShell profile's SIM,
server or SD card, [open that profile](GIZMONDO.md#gtshell-launch-options).
For controls, see [Frontend workflows](FRONTENDS.md#factory-input-profiles).
For rendering details and limits, see [Graphics](GPU.md).

Unless marked **Desktop only** or **Android only**, settings apply to both host
platforms. **PocketPC** and **Gizmondo** identify the emulated device, independently
of the host platform. Platform-specific headings apply to every row below them.

## Where to change settings

On Desktop, **Settings** groups **Emulator**, **Game options**, **Input** and
**Platforms**. Under **Input**, select **Keyboard** or **Controller**.
Under **Platforms**, switch between **PocketPC** and **Gizmondo**. **Save**
applies changes to both tabs and **Cancel** discards the draft.

On Android, open **Settings → Platforms** from the library and choose the
device. Use the game's **Settings** menu for overrides. Android saves accepted
changes immediately.

Unless stated otherwise, relaunch the game to apply changes. Global defaults
apply to both platforms' games where relevant. An explicit per-game override
takes precedence over its global default. Imported settings can differ from
factory defaults: automatic detection and the import assistant can select them.

Desktop stores defaults in `config.json`, or `config-steamdeck.json` with
`--steam-deck`. Android uses the shared configuration model in its app library.
Per-game entries are persisted in `library.json` and the game's `game.json`. These are shared model
contracts, not a promise that every platform exposes the same controls.

## Emulator options

### Graphics — Desktop and Android

| Option | Choices and behavior |
| --- | --- |
| **GPU rendering** | On by default. Selects host OpenGL for GLES 1.x and [native and managed Direct3D Mobile](GPU.md#direct3d-mobile). Turn it off to use software rendering for both. GLES 2.0 uses host OpenGL regardless. This does not change GDI/GAPI software drawing into GPU game rendering. |
| **OpenGL ES internal resolution (host OpenGL)** | **Native**, **2×**, **3×**, **4×**; default Native. Scales supported GLES 1.x, GLES 2.0 and Direct3D Mobile rendering. Driver/engine limits still apply. For Gizmondo, the selected multiplier also sets the non-GLES presentation size floor; see [internal resolution](GPU.md#internal-resolution). |
| **Apply to all resolutions, including sizes other than 320×240** | With a multiplier selected, unchecked restricts scaling to 320×240 and 240×320. Checked also scales other surface sizes. It does not force the guest to report another screen size. |
| **Frame rate limit** | **10**, **15**, **20**, **30**, **45**, **60**, **120 fps**, **Unlimited**; default 60. The default for games without an override. Caps completed presentations, including GDI window repaints and full-canvas copies, GAPI, DirectDraw and EGL. Intermediate updates can be coalesced. A limit cannot speed up a slow game and is independent of recording FPS. |

Host OpenGL can itself be implemented by a software driver. PocketHLE-Reborn does not
bundle a selectable llvmpipe backend. See [rendering and presentation](GPU.md#rendering-and-presentation)
before interpreting `CPU_UPLOAD` or `GPU_SHARED` messages.

### Desktop-specific graphics and recording

| Option | Choices and behavior |
| --- | --- |
| **Graphics adapter** / **Choose GPU in Windows…** | On native Windows, shows detected adapters and opens Windows Graphics settings. Select this executable there, then restart PocketHLE-Reborn. This is an OS preference, not an in-app adapter switch. Not shown under Wine/Proton or on Linux. |
| **VSync (PC / Steam Deck)** | **Synchronize with the display**, on by default. Controls the host window's swap synchronization. Restart the application to apply; independent of the game's frame limit. |
| **Recording format** | **AVI (MJPEG + PCM)** or **MP4 (H.264 + AAC)** when the encoder is available. An unavailable MP4 encoder is reported in the interface. |
| **Recording quality / frame rate** | Low, Medium or High at **30 FPS** or **60 FPS**. Default Medium at 30 FPS. Affects recordings, not emulation speed or internal resolution. |

Android has no settings for Desktop VSync, Desktop recording presets or the
Desktop **Upscale ×2** window action. GLES internal-resolution scaling is
available on both platforms and is a separate feature.

### Misc and diagnostics

| Option | Availability and behavior |
| --- | --- |
| **Show FPS on game screen** / **Show FPS** | Both; on by default. Displays the presentation counter inside the game image. It is not a count of game simulation steps or unique visual changes. |
| **Show IPS on game screen** / **Show IPS** | Both; off by default. Changed images per second, based on the logical RGB565 image. GLES measurement uses CPU pixel readback and can affect performance; this is not an instruction counter. |
| **Show CPU/GPU/RAM usage** | Desktop and Android. Off by default. Shows CPU, GPU and RAM on separate lines inside the top-left corner of the game image, independently of FPS and IPS. Android applies changes on the next launch. See [counter definitions](GPU.md#fps-and-frame-limits). |
| **Experimental VFP fast mode** | Both. Off by default and applied on the next launch. Relaxes ARM floating-point accuracy for speed on supported hosts. Results, rounding and flags can differ, which can affect gameplay. Use the same mode when saving and restoring a snapshot. |
| **Library root** / **Game library folder** | Both; read-only display of the active library directory. Not a folder picker. Desktop can select a custom root with `POCKETHLE_LIBRARY`; see [library storage](../README-DETAILED.md#library). |
| **Verbosity (0..3)** / **Log verbosity** | Both; normal default 1. Higher levels produce more diagnostic output and can affect timing. |

PocketHLE-Reborn automatically logs missing APIs in the library folder. Desktop writes
`pockethle-unimplemented-apis.log` and Android writes `pockethle-unimplemented.log`.

### Android display and controls

Under **Display and controls**:

| Option | Choices and behavior |
| --- | --- |
| **Control opacity** | 10–100%; adjusts the on-screen control overlay. |
| PocketPC arrows and stick size | **Normal** or **Big**. Bigger controls can reduce the space available for the game image. |
| Gizmondo arrows and action buttons size | **Normal** or **Big**. Independent of the PocketPC control size. |

## Presentation filter

**No filter** is the default for every application or Windows CE image entry.
Each entry remembers its own selection for the next launch.
The choices are No filter, Reconstruction, SMAA, SMAA Soft, xBRZ, Bicubic,
Lanczos, Bilinear and Nearest.

| Platform | Where to change it |
| --- | --- |
| Desktop | While the application is running, choose **Features → Scaling Filter** or press **F9** to cycle filters. |
| Android | Open the entry's **Settings → Graphics → Scaling Filter** to choose a filter. Press **F9** on an external keyboard while the application is running to cycle filters immediately. |

For PocketPC and Gizmondo, [controller shortcuts](FRONTENDS.md#colors-physical-feedback-and-host-shortcuts)
also cycle the current entry's filter. See [filter choices and rendering cost](GPU.md#display-size-and-filters).

## Shaders

On Desktop open **Features → Shaders**. The running game takes priority over
the library selection. On Android use **⋮ → Settings → Shaders** in the
library to manage files, **⋮ → Shaders** on a game to configure it, or
**Menu → Shaders** during play. Both versions group **Tune Shader** and **Save as preset**
under the selected configurable shader. **Export complete pack…** follows
**Graphics pack**. Without a game only the shared library is available.

**PocketHLE-Reborn Essentials** is built in. Select a game, open **Display shader**
and pick a look. New games start at **Off**. Try **Pure HD** for subtle detail,
**NextGen** for stronger relief, **Grand Tour** for radial motion, or
**Golden Hour** and **Cinematic** for warm and cool lighting. **Neon Pulse**
adds glow, **Arcade Pop** boosts color, **Miniature** blurs around a focus
band and **Gizmondo LCD** adds a panel pattern. **Cel Shade** simplifies
shading and outlines edges. **Comic Ink** adds printed dots and hatching.
These are screen effects and also affect menus and text.

**Relief and Light** treats image brightness as surface height. Tune fine and
broad relief, then change the lighting angle and gloss. Raise edge protection
for text. Increase the light threshold to limit bloom and flares to bright
spots. Set lens flare, star rays and chromatic fringe to zero to reduce sampling.

The four **Depth** variants add a second pass for games with shared depth.
Try the regular version first, especially with xBRZ or on 2D games.
Built-ins are read-only. Use **Save as preset** to make an exportable,
removable copy. Imported shaders may have the same title.

1. For external files, choose **Import shader or graphics pack**. Select a file or a ZIP exported
   from **Shaders** (128 MiB maximum). Extract other archives first.
   For [Libretro presets](COMPATIBLE-SHADERS.md), keep the folder structure.
   Desktop reads the sources automatically. Android asks for each distinct
   source. Import never overwrites an installed file. The GPU compiles the
   effect when you use it.
2. Choose a **Display shader** and a **Graphics pack** independently, or set
   either to **Off**. Desktop uses **Save** or **Cancel**. Android saves each
   selection immediately. Import, export and removal are immediate on both.

| File | Effect | When it applies |
| --- | --- | --- |
| `.glsl` | PocketHLE-Reborn display effect | On return to play |
| `.glslp` | Libretro display preset with 1–4 passes | On return to play |
| `.phgfx` alone | GLES 1.x color rules for the matching game ID | On game restart |
| Graphics pack ZIP | [Material rules and replacement PNGs](#capture-a-route) | On game restart |

Both GLES 1.x and GLES 2.0 games can use a display shader alongside
a texture pack. Keep packs for the two APIs separate. GLES 1.x GPU supports
live material effects except on GoForce 5500. GLES 2.0 and GoForce 5500
use texture-only packs with one PNG per rule. Import the exported ZIP directly.

Restart after changing or removing a pack. Existing pack selections migrate
automatically. Only switching off or replacing the display shader clears its
adjustments. The [scaling filter](#presentation-filter) is saved separately.

Use **F3** or the controller's **Toggle shader** command to compare the
result with the filtered game image during play. This leaves the graphics
pack and saved selection intact. In **Tune Shader**, F3 toggles **Original**.

During normal play, select a preset with parameters and choose **Tune Shader**.
The game keeps running. Sliders replace the
virtual buttons on either side, with actions above the game. In Android
portrait, both sit below the game. With **Maximize Screen**, the controls
still overlap the image. When there is only a toolbar, scroll it horizontally.

On Desktop and Android, each column spaces its sliders evenly and scrolls
when needed. Use the D-pad or left stick. Up/down moves through the toolbar,
then the left and right columns. Left/right adjusts the selected slider.
The bottom button activates a control. The top button cancels tuning.

On Desktop, the tuning controls stay visible in fullscreen. Use **F12** to
show the main toolbar. Changing the filter or rotation
keeps tuning active. Switching pages discards unsaved changes.

- **Original** bypasses the display shader and keeps the filter and active pack.
- **Defaults** restores the preset values and clears **Original**.
- **Save** returns to the usual controls. Desktop also saves the two selections.
- **Cancel** discards tuning changes. Desktop returns to Shaders.
  Android returns to play, as does Back.

[Depth effects](../examples/shaders/README.md#depth-atmosphere) temporarily
use the filter alone with xBRZ or when shared depth is missing.
If a new display effect fails to compile or allocate, the previous working
effect stays active. At launch or after a failed resize the filter takes over.
If SMAA is unavailable, the game can still display with reconstruction alone.

After **Save**, reopen **Shaders** and use **Save as preset** on a configurable
`.glslp`. Give it a new name without the extension. The copy owns its sources
and uses the saved slider positions as defaults. The game keeps its selection.

**Export** bundles a preset with its sources or a graphics pack with its
replacement PNGs. Exporting the original preset omits per-game adjustments.
**Remove** clears that selection for all games and deletes the installed
copies only. On Android tap the library item for both actions. If PocketHLE-Reborn
cannot identify the files of a damaged pack, it reports where it kept them
for recovery.

### Complete packs

Choose a `.glslp` and a graphics pack for the same game, then **Export complete
pack…**. Desktop uses the current selections and ZIP filename. Android uses
the saved selections and prompts for the pack name. Use 1–64 ASCII letters,
digits, spaces, underscores or hyphens. The ZIP includes the preset with
the game's values as defaults, all passes, material rules and replacement PNGs.
Only share assets you have permission to distribute.

Import the ZIP once. Choose its matching names under **Display shader** and
**Graphics pack**, save on Desktop, then restart the game. The pack requires
the same library game ID. Another release may use different textures.
The two copies remain independent. Removing one keeps the other.
If a name is taken, export under a different name. Renaming just the ZIP
does not change the names inside.

### Material Inspector (Desktop)

**GLES 2.0** — In the game's **Shaders** page, enable **Capture GLES 2.0
textures on next launch**. Start without a snapshot, reach the scene and
open **Shaders → Capture materials**. Select a thumbnail.

1. With **Graphics pack** off, **Highlight (4 s)** briefly substitutes magenta
   for matching textures. The game still shades them. A shared texture can
   mark several objects. A mask or normal map may look different or show no
   visible change.
2. **Edit original colors** adds the captured image to the draft.
   **Replace texture…** supplies a PNG and keeps existing adjustments.
   Pick a finish. **Reset colors** keeps the draft image.
3. With **Graphics pack** off, select **Tune material** to adjust one draft
   texture during play. The preview fits within 256 × 256 pixels. **Original**
   shows the game's own texture even when the draft uses a replacement.
   **Defaults** resets the sliders for the chosen finish. **Apply** updates
   the draft. **Cancel** discards slider changes. Both end the preview.
4. **Create graphics pack** applies each edit once to the full-size image,
   preserving alpha. **Save** and restart to play with the pack. Capture can
   remain off. Copies start from the saved pixels with neutral controls.
   The original slider positions are not stored in the pack.

**GoForce 5500** — Choose **Capture textures** in play. Select a thumbnail, use
**Export PNG** or **Replace texture…**, then **Create graphics pack**,
**Save** and restart. [Route capture](#capture-a-route) works without a
launch setting. Matching images share a replacement across texture units.
Material effects, live tuning and highlighting are unavailable.

**Other GLES 1.x GPU profiles** — Capture directly in play.

1. In a GLES 1.x GPU scene, open **Shaders** and choose **Capture materials**.
   Select a texture thumbnail or its numbered button if no preview is available.
   **Highlight (4 s)** marks matching surfaces in magenta. For highlighting
   or live tuning, launch the game with **Graphics pack** set to **Off**.
2. Choose a base effect and **Assign effect**. Use **Original colors** to
   start from the game's colors. Shared signatures affect every matching object.
   **Gloss paint**, **Polished steel**, **Wet asphalt**, **Water tint**,
   **Foliage**, **Warm light** and **Tinted glass** tint existing highlights.
   They preserve opacity and do not generate reflections, motion or halos.
3. **Tune material** previews that draft entry in play. Adjust brightness,
   contrast, saturation, hue and RGB gains. **Intensity** blends the whole effect.
   For these seven finishes, **Highlight boost** scales the added light from
   0 to 5×. Lower **Highlight threshold** to reach darker pixels. Try 3×
   and 0.25 for a strong effect. High settings can wash out detail.
   **Original** bypasses this edit while keeping the display shader.
   **Defaults** restores the base effect. **Apply** updates the draft.
   **Cancel** leaves it intact.
4. Repeat for other materials. Capturing again keeps the draft for this game.
   **Update effect** keeps the eight color controls and mask. Switching
   finishes resets boost and threshold to the new defaults.
   **Remove** deletes one draft entry.
5. Enter a new name and choose **Create graphics pack**. This installs and
   selects the [pack](../examples/shaders/README.md#game-specific-graphics-packs).
   **Save** records the selection for the next game launch.

To make a variant, select a pack and choose **Edit a copy of selected pack**
with an empty draft. Existing masks are preserved. **Discard draft** leaves
installed packs intact. Create the file before switching games or quitting.
Both platforms use exported packs with PNGs. Editing requires Desktop.

#### Capture a route

The default **500 ms** scan keeps thumbnails. To retain originals, choose
**5 s**, **15 s**, **30 s**, **60 s** or **Manual**, then **Capture textures**.
GLES 2.0 requires capture enabled before launch. Play normally, including
in fullscreen. Tap **Menu/Start** to focus the capture actions. Use up/down
to choose, the bottom button to confirm or the top button to resume play
without stopping capture. **Save**, the timer or a capture limit returns you to the
inspector. **Cancel** or leaving gameplay discards the new recording.

Capture retains up to 2,048 material signatures and 64 MiB of source data.
It skips images over 2,048 pixels per side. One texture can match several
materials. Choose **Export all…** before another capture or a game change.
The export runs in the background. If the ZIP would exceed 128 MiB, record
a shorter section.

| ZIP | Where to open it | Purpose |
| --- | --- | --- |
| **Export all…** | Desktop **Material Inspector → Import edited ZIP…** | Edit the captured PNGs and recover their material assignments. |
| **Export** on a graphics pack | **Import shader or graphics pack** on Desktop or Android | Install a playable pack for the same game ID. |

1. Keep `manifest.json` at the ZIP root and all PNGs under their original
   names in `textures/`. Older exports without fingerprints need a new capture.
2. Start with an empty draft for the same game and import the edited ZIP.
   Only changed pixels or dimensions add rules. Re-encoding identical pixels
   leaves the draft empty. Each changed PNG restores all its signatures.
3. Where supported, select a draft entry to adjust its finish. For effects
   alone, start directly from a capture. GoForce 5500 uses the PNGs as supplied.
4. Name the pack, choose **Create graphics pack**, **Save** and restart.

A pack allows 512 rules and 128 MiB of decoded images including mipmaps.
Shared images count once per matching rule. If either limit is exceeded,
the inspector rejects the entire import. Restore some original PNGs and retry.

#### Texture replacement

- Select a thumbnail or draft entry to see the replacement PNG or captured
  source beside its controls. In narrow windows the controls move below it.
  The preview fits within 256 × 256 pixels. A quick scan enlarges only the
  thumbnail. Where available, **Tune material** previews effects in play.
- **Export PNG** writes the original base image with alpha. After a quick
  scan the texture must still be loaded.
- On GLES 1.x except GoForce 5500, choose **Assign effect** first.
  **Original colors** preserves the PNG colors. Live tuning shows the effect on the game's own image.
  Restart with the saved pack to see the effect on the replacement.
- On GLES 2.0 only [static textures](GPU.md#gles-20-texture-packs) qualify.
  Start normally to apply a pack, since a snapshot can skip uploads.
- Use a PNG at 1×, 2× or 4× both dimensions, up to 2,048 pixels per side
  and 24 MiB per file. **Restore original** clears the draft PNG and
  removes its texture-only rule on GLES 2.0 or GoForce 5500.

## How CPU speed profiles work

PocketHLE estimates how long each block of ARM instructions would take on the
selected CPU, including the cost of common math and memory operations. It uses
[historical benchmarks](../vendor/unicorn-engine-sys/POCKETHLE.md#experimental-pacing)
as a guide and waits briefly only when running ahead. **Unicorn ARM CPU** skips
this accounting. Historical profiles charge for line and page misses. XScale
profiles share lines between reads and writes. ARM920T and StrongARM only
fill lines on reads. Gizmondo uses console measurements. PocketPC estimates
memory costs from copy speeds. StrongARM and XScale also account for workloads
that cycle through both code and data, such as software rendering.
GPU timing and the FPS limit are separate settings.
CPU speed profiles force **Native** internal resolution for the session.
Selecting GPU timing alone leaves the saved resolution in effect.

## Global PocketPC options

Open **Settings → Platforms → PocketPC** for PocketPC and Windows Mobile defaults.
Android groups the layout choice under **Touch controls**.

| Option | Choices and behavior |
| --- | --- |
| [**Processor profile**](#how-cpu-speed-profiles-work) | **Unicorn ARM CPU** (default) runs without a CPU speed limit. **StrongARM SA-1110 (206 MHz)**, **Samsung S3C2440 (400 MHz)**, **Intel PXA255 (400 MHz)** and **Intel PXA270 (520 MHz, XDA Flame or 624 MHz)** report the selected CPU and approximate its speed for native ARM games on next launch. MIPS games and standalone Windows CE images are unaffected. |
| [**Emulate original GPU speed**](GPU.md#experimental-gles-1x-timing) | Off by default. On next launch, approximate the speed of the Intel 2700G or GoForce 5500 selected by the native game's GLES 1.x compatibility profile. Generic profiles and standalone Windows CE images are unaffected. |
| **Tilt input (accelerometer)** | **Use physical accelerometer**, **Simulate left/right tilt with arrows**, **Simulate tilt in four directions with arrows**. Per-game PocketPC settings can override this default. |
| **Touch layout** | Android only: **Classic** or **Controller**, default Classic. Same guest commands, different on-screen arrangement; independent of per-game Control mode. |

Tilt input supplies the *guest accelerometer*. It is different from the
per-game accelerometer mapping below, which turns physical movement into arrows
or relative stick aiming.

## Global Gizmondo options

Open **Settings → Platforms → Gizmondo** on Desktop or Android. These settings apply
to Gizmondo entries, including imported GTShell profiles.

| Option | Behavior |
| --- | --- |
| **GPS / host location (GPS1)** / **GPS / device location (GPS1)** | Allows GPS1 to use the real host location provider where available. Host permission and location availability still apply. |
| **Telephony (PAL1)** | Off by default. Uses the host SIM and cellular service when available. Real SMS submission requires consent per message. Host radio is the default when PAL1 is enabled and the profile has no saved radio choice. To use the host SIM, leave **SIM Emulation** off in the GTShell launch dialog. To use a virtual SIM, enable it there and edit its operator, signal quality and identifiers. See [GTShell launch options](GIZMONDO.md#gtshell-launch-options). |
| **GPRS/data** | On by default. Lets supported Gizmondo apps use the host's Internet connection, including Wi-Fi or Ethernet. Works independently of **Telephony (PAL1)**. Relaunch the entry after changing it. |
| **Bluetooth hardware (Classic / RFCOMM)** | Enables the supported real Bluetooth Classic provider; does not emulate a remote peer. Requires host hardware, service and permissions. |
| **Camera hardware (CAM1)** | Allows the game to acquire the host camera when requested. Android uses the supported device camera provider. |
| **Maximize screen size by allowing controls to overflow it** | Android only. Allows controls to overlap the game to leave a larger image; aspect ratio is preserved. Off by default. |
| **Gizmondo Real Hardware Speed Emulation** | Off by default. On next launch, approximate the 400 MHz S3C2440 CPU and [GoForce 4500 GPU](GPU.md#experimental-gles-1x-timing) for Gizmondo and GTShell. Independent of PocketPC settings. |

GPS, Bluetooth and camera access default to on. The host still needs supported
hardware and the required permissions. See the [Gizmondo service guide](GIZMONDO.md)
for providers and platform limits.

## Keyboard and external controller options

Open **Input** and select **Keyboard** or **Controller**. Both PocketPC and
Gizmondo support separate assignments for short and long presses.
See the [input editor workflow](FRONTENDS.md#visual-input-editor--desktop-and-android)
for capture, timing, reset and saving.

**Stylus speed (pixels)** ranges from 30 to 1200, default 240. It controls
PocketPC relative stylus movement. The controller editor uses connected host
controllers; pairing and driver configuration remain host OS tasks.

Both profiles let you assign **Toggle shader**, **Save Snapshot** and
**Load Snapshot** to a controller. Reserved keys appear in red and cannot
be assigned to guest commands or grid zones. See the
[input editor](FRONTENDS.md#visual-input-editor--desktop-and-android) and
[host shortcut table](FRONTENDS.md#colors-physical-feedback-and-host-shortcuts)
for the full command list, reset behavior and immutable shortcuts.

## Per-game PocketPC options

### Controls

| Option | Choices and behavior |
| --- | --- |
| **D-pad dead zone** | **Small (sensitive)**, **Medium**, **Large (precise)**; default Large. Controls directional activation from analog input. |
| **Tilt input** | Emulator default, or one of the three global Tilt input modes. Supplies the guest sensor APIs. |
| **Accelerometer mapping** | Slider: **Disabled**, **Low sensitivity**, **Medium sensitivity**, **High sensitivity**. Uses a physical host/device/controller accelerometer as control input. Hold the device in the intended playing position at launch for calibration. The Tilt input control is disabled while this mapping is active. |
| **Accelerometer output** | **Arrows** or **Stick**; available when mapping is enabled. Stick uses relative aiming, without moving the visible stylus or changing grid assignments. |
| **Smartphone keypad mapping** | Off by default. Converts PocketPC buttons to Windows Mobile smartphone keys on Desktop and Android. Existing keyboard/controller assignments keep working; on-screen labels show the resulting keys. Virtual buttons also move to the [Smartphone positions](FRONTENDS.md#smartphone-keypad-mapping) on Desktop and Android, using the existing slots and dimensions. See the mapping below. Restart the game to apply. |
| **Swap action / P buttons** | Exchanges A/B/C/Action with P1–P4 for the supported control paths. Applied before Smartphone keypad mapping. |
| **Control mode** | **Normal** uses the configured bindings. **Touch steering** converts directions into stylus movements and offers a test screen. **Touch zone mapping** provides **Configure Grid** and **View Grid**. **Direct Keyboard** sends physical keys to the guest on Desktop and Android. It hides the game controls and keeps the orange system buttons centered. |

For a PocketPC application that needs a physical keyboard, select **Game Options → Controls → Control mode → Direct Keyboard** and relaunch. If it starts another program, select the mode on the launcher entry. PocketPC applications default to **Normal**.

[Direct Keyboard](FRONTENDS.md#direct-keyboard-input) keeps host shortcuts reserved. It temporarily disables tilt simulation, accelerometer mapping, Smartphone keypad mapping and action/P swaps. The saved values are available again when you switch modes. The PocketPC gamepad dead zone remains adjustable.

With **Smartphone keypad mapping** enabled:

| PocketHLE-Reborn button | Phone key |
| --- | --- |
| Tab / Esc | Left / right soft key (F1 / F2) |
| Turbo | 5 |
| P1 / P2 / P3 / P4 | 1 / 3 / 7 / 9 |
| A / B / C | * / # / 0 |
| Action | Enter (unchanged) |
| Directions | Arrows (unchanged) |

This is a generic input conversion, not automatic game detection. It does not
send numeric 2/4/6/8 in addition to arrows. **Swap action / P buttons** first
exchanges button groups; the phone conversion then follows the resulting logical
button. A touch-grid binding still sends a stylus touch, not a phone key; saved
bindings retain their original logical names. **Touch steering** still converts
directions into stylus movements: use **Normal** control mode when a phone game
needs arrows. Relative aiming, rotation and emulator shortcuts retain their behavior.
Physical host F8/F9 remain reserved even though the phone's * / # use those guest
key codes. Disable the option for games expecting ordinary PocketPC buttons.

**Configure Grid** edits assignments over the running game; **View Grid** previews
saved assignments. See the [touch-grid workflow](FRONTENDS.md#touch-zone-mapping)
for sizes, shortcuts and saving. The grid maps inputs to the existing single
stylus; it does not add a multitouch API to a game.

### Graphics

On Desktop and Android, PocketPC game settings show **GPU compatibility
profile** and **OpenGL ES surface format** only when PocketHLE-Reborn detects OpenGL ES.
**GAPI display compatibility** appears only for GAPI drawing. A game using
GAPI just for buttons does not need it. A game using both graphics APIs can
show both sets of controls. Changing the launch executable can change which
options appear. Hidden values are preserved. Windows CE images keep both sets
because they can launch different applications.

| Option | Choices and behavior |
| --- | --- |
| **Orientation** | **Portrait** or **Landscape**. Switching orientation swaps the dimensions if a matching size exists. Otherwise PocketHLE-Reborn uses 320×240 in landscape or Auto in portrait. |
| **Resolution** | **Portrait** offers Auto (estimated 240×320 or 480×640, depending on executable metadata), 176×220, 240×320, 240×400, 480×640 and 480×800. **Landscape** offers 320×240, 400×240, 480×320, 640×480 and 800×480. Desktop and Android use the same list. Restart the game after changing the size. |
| **Frame rate limit** | Emulator default, 10/15/20/30/45/60/120 fps, Unlimited. Emulator default inherits the global choice; explicit Unlimited overrides it. |
| **GPU compatibility profile** | **Generic OpenGL ES (1.1, Common)**, **NVIDIA GoForce 5500 (OpenGL ES 1.1, Common)**, **Intel 2700G (OpenGL ES 1.0, Common-Lite)**, **Generic OpenGL ES (2.0, Common)**. Emulates guest driver capabilities; does not select the host GPU. |
| **GAPI display compatibility** | **Linear scanlines** or **Rotated LCD columns** (Android: **Columns (early portrait LCD)**). Compatibility with guest framebuffer pitch/orientation expectations; not a general rotation control. |
| **OpenGL ES surface format** | **Auto**, **RGB565 only**, **RGBA8888 only**. GLES 1.x configuration catalogue policy. Auto follows the chosen driver's catalogue/order and the game's EGL request; it is not a random format selection. |

If a game runs too fast, try **Frame rate limit → 15 fps** or **30 fps**
for that game. The limit can slow gameplay when the game advances one step
per image. It leaves the system clock and audio rate unchanged. **Unlimited**
removes the wait. See [GDI frame pacing](GPU.md#gdi-frame-pacing) for details.

For **Big Range Hunting 3D** (Hunting3D.exe), choose **Landscape** and **320×240**
and restart the game. This edition checks for landscape dimensions even though
its warning asks for portrait. Rotating the picture cannot change that check.

Import or an executable switch can detect GLES2 imports and select its profile.
Ambiguous GLES1 Common applications can prompt for the driver; an imported profile
is still user-selectable. Changing the profile does not translate a GLES1 binary
into a GLES2 application. Information uses the selected launch executable for
detection. See [import workflows](FRONTENDS.md#desktop-focus-and-import-launch-settings-prompt).

### Misc and device identity

| Option | Choices and behavior |
| --- | --- |
| **OS version** | **Default (WM 6.x)** reports CE 5.2. **Automatic** uses the [tile estimate](FRONTENDS.md#library-tile-metadata) at launch, falling back to 5.2 for unknown or managed EXEs. Fixed choices override detection. WM 2003 / SE report 4.20 / 4.21 and WM 5.0 reports 5.1. The setting affects version queries and related APIs without changing the shell. |
| **OEM model (readable text)** | Optional reported device model override. |
| **Platform type (readable text)** | Optional reported platform override. |
| **Random seed override (compatibility)** | Empty uses normal behavior; a decimal value 0–4294967295 forces the supplied seed for intercepted `srand` calls. Not a hardware identifier. |
| **Owner name (PocketPC)** | Optional guest owner-name override. |
| **Device name (Preset ID — ASCII)** | Per-game readable identity override. |
| **Preset ID override (hexadecimal)** | Explicit Preset ID bytes; takes precedence over the readable per-game name. |
| **PocketPC ID (Platform ID — hexadecimal)** | Per-game platform identifier bytes. Empty identity overrides inherit the corresponding defaults. |

Enter contiguous hexadecimal pairs for the PocketPC Preset ID, then relaunch
the stopped game. An empty field uses the readable name or default. The
override changes the Preset bytes returned to that game; Platform ID, owner
name and shared registry identity keep their individual values. Use the
registration code associated with the selected identity.
[DEVICE_ID details](WINCE-RUNTIME.md#pocketpc-device-identity)

**Support libraries**, where shown, is imported
dependency information, not an editable DLL-override setting.

## Per-game Gizmondo options

| Section / option | Choices and behavior |
| --- | --- |
| Controls: **D-pad dead zone** | Small, Medium or Large, as for PocketPC. |
| Controls: **Tilt input** | Physical accelerometer; the PocketPC simulated-tilt selector is not offered. |
| Controls: **Accelerometer → arrows** | Disabled, Low, Medium or High sensitivity. Maps real physical tilt to directional controls; no PocketPC Arrows/Stick output selector. |
| Graphics: **90° Screen Rotation** | Off by default. Enable for homebrew that expects a 240×320 screen and draws sideways. Restart the game to apply. |
| Graphics: **Frame rate limit** | Emulator default or the same explicit limits as PocketPC. |

Desktop and Android show the Gizmondo controls in landscape. The default game
resolution is **320×240**. With **90° Screen Rotation** enabled, the game draws
at **240×320** and PocketHLE-Reborn turns the picture clockwise to fit the same
landscape screen. The D-pad, buttons and performance counters stay in place.
Existing Gizmondo profiles with explicit QVGA already have this option enabled.
To restore a snapshot, use the same setting as when you saved it.

Gizmondo uses the GoForce 4500 driver profile and its RGB565 EGL catalogue.
There is no per-game GPU-profile selector or EGL surface-format override. Global
GPU rendering and GLES internal-resolution choices still apply. Gizmondo has no
PocketPC Control mode, phone-key swap or per-game PocketPC identity section.
Use **Settings → Platforms → Gizmondo** to configure hardware. PocketHLE-Reborn preserves the stored
console identity automatically.

## Other launcher and in-game actions

These are actions or live controls, rather than additional per-game settings.

| Action | Availability and purpose |
| --- | --- |
| **Information** | Both; detected game/API/hardware information and the selected launch executable. |
| **Switch Launch Executable** | Desktop and Android, for PocketPC and Windows CE. Lists installed executables, saves the selection and runs the shared launch-advice workflow where necessary. |
| **Add/Replace Data** | Desktop and Android. Choose a destination and browse or create subfolders. Gizmondo adds **SD Card**. **Device Root** is shared on Pocket PC and private to each Windows CE image. ZIP extraction preserves folders. |
| **Rename**, **Remove**, **Application ID** | Both platforms; library management. Removing a title is distinct from stopping its emulation. |
| **Upscale ×2** | Zoom the game image up to 2× inside the current Desktop window. If space is limited, the image fits proportionally. Press again to return to 1×. Direct Keyboard keeps the image just below Exit and Rotate. Fullscreen uses its own scaling. |
| **Shaders** | [Manage files, assign effects and tune a preset](#shaders). |
| **Scaling Filter**, **Rotation**, **Fullscreen** | See [per-application filters](#presentation-filter). The in-game rotation button (F7 on Desktop) turns the picture 90° clockwise per press and saves the angle for this game. F12 toggles fullscreen. |
| **Screenshot**, **Record video** | Desktop F10 and F11 capture the rendered game rectangle with its rotation, filter and visible shader effects. A snapshot saves emulation state separately. |
| **Save Snapshot**, **Restore Snapshot** | See [snapshot controls and slot locations](FRONTENDS.md#experimental-snapshots). |
| **Volume**, **Brightness**, **Power**, **Geofence** | Gizmondo device controls. Colors can use the startup **Fake GPS** choice, manual coordinates or a randomized location near the Eiffel Tower; language, multiplayer origin and unlock workflow are described in [Colors](GIZMONDO.md#colors). |
| **Backup**, **Restore**, updates | Both platforms; launcher maintenance. Backup restoration is distinct from loading a game snapshot. |
| Capture library (**Recordings**) | Desktop only; browse screenshots and videos. See the [capture gallery](FRONTENDS.md#desktop-capture-gallery). |

Import assistants configure the same settings listed here; they are not a
second set of options. A diagnostic dialog offers details, copy and return to
library, plus Continue when the current session can still run. See
[session diagnostics](FRONTENDS.md#session-diagnostics) for error classification.

## Windows CE entries — Desktop and Android

**Device Identity → Windows CE profile** selects CE 2.11, 3, 4, 5 or 6 explicitly. It determines
the system version and API-set ABI. Export names come from the imported image.
Changing the profile can invalidate a snapshot captured with the previous
profile. Screen, rotation, the [presentation filter](#presentation-filter)
and [shader](#shaders) reuse the existing per-entry settings. The guest desktop uses
[host keyboard and pointer input](FRONTENDS.md#android-controls).

On Desktop and Android, Windows CE images default to **Direct Keyboard**. Under **Game Options → Controls → Control mode**, choose **Normal** to use the configured bindings instead. Relaunch the image after changing modes. Normal restores the on-screen controls.

The [Windows CE guide](WINDOWS-CE.md) owns import requirements, storage isolation,
Add/Replace Data destinations and launch-executable selection.
