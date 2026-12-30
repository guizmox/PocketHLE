# Graphics, presentation and performance

[Graphics settings](OPTIONS.md#graphics--desktop-and-android) · [Game compatibility](COMPATIBILITY.md) · [Rotation and input](FRONTENDS.md#image-geometry-and-input)

## Rendering and presentation

On Desktop and Android, open **Emulator Options → Graphics**.

| Game API | GPU rendering switch | [Internal resolution](#internal-resolution) | Presentation |
| --- | --- | --- | --- |
| Native GLES 1.x | On for host GL, off for software | With host GL, except [multisampled surfaces](#intel-2700g-driver) | Shared texture or CPU upload |
| [Native Direct3D Mobile](#direct3d-mobile) | Same as GLES 1.x | With host GL | RGB565 at guest resolution |
| .NET CF GLES 1.x and [Direct3D Mobile](#managed-direct3d-mobile) | Same as GLES 1.x | With host GL | RGB565 for Windows Forms |
| [GLES 2.0](#generic-opengl-es-20-programmable-rendering) | Always uses host GL | Window only, if supported | Shared texture or CPU upload |
| [GDI, GAPI and DirectDraw](#native-window-repaint-and-gapi-presentation) | No effect on game drawing | No extra detail | CPU upload |

`CPU_UPLOAD` describes how the image reaches the screen. The GPU may still have rendered it.

## PocketPC/WinMobile graphics compatibility options

With **Unicorn ARM CPU**, choose **Graphics → GPU compatibility profile**
and relaunch. The table describes guest GLES drivers. The host renderer stays
independent. [Historical profiles](OPTIONS.md#how-cpu-speed-profiles-work)
either select a fixed GLES 1.x driver or disable EGL, GLES and Direct3D Mobile.

| Profile | Selection on import | Behavior |
| --- | --- | --- |
| Generic OpenGL ES 1.1 | Default or ambiguous `libGLES_CM.dll` | Standard fixed function |
| NVIDIA GoForce 5500 | Manual | AR10/AR11 combiners, OES VBOs and a depthless RGBA8 pbuffer |
| Intel 2700G | `libGLES_CL.dll` without GLES 2.0 | [X51v Common-Lite 1.0](#intel-2700g-driver), PVRTC and enhanced texture blending |
| Generic OpenGL ES 2.0 | Direct `libGLESv2.dll` import or runtime link with `glCreateShader` | Programmable rendering |

The [Compatibility dialog](FRONTENDS.md#pocketpcwinmobile-compatibility) prompts for
ambiguous imports. Reimport preserves the saved profile.

### Experimental GLES 1.x timing

- **PocketPC/WinMobile** enables timing when the [device](HW_PROFILES.md#gpu) includes a GPU. The built-in [Intel 2700G](../profiles/gpu/intel2700g.toml) and [GoForce 5500](../profiles/gpu/goforce5500.toml) use peak rates pending device measurements. Choosing a driver manually under Unicorn leaves timing off.
- **Gizmondo → Gizmondo Real Hardware Speed Emulation** uses [GoForce 4500 timing](../profiles/gpu/goforce4500.toml). Three console runs of HARDWARE DIAG (driver 1.1.10.3200) measured about 323k triangles/s in large batches and 56.9 MPixel/s opaque or 29.3 MPixel/s blended. The profile accounts for clears separately.

For triangles, strips and fans, the queue charges the slower of geometry and
estimated fill by default. A [serial pipeline](HW_PROFILES.md#gpu) adds both times. Points and lines are excluded. Disabling timing skips sampling.
GLES finish, readback and swap wait for outstanding work. On paired PocketPC/WinMobile
profiles, native Direct3D Mobile draws share the queue and `Present` waits for it.

On the 4500, HARDWARE DIAG measurements give these estimates:

- A draw takes at least 12 µs. Switching a sampled texture costs 48 µs per unit. Each additional texture adds 16.6 ns per pixel.
- Clearing color or depth costs 601 µs per 320×240 attachment, scaled to the writable area. Draw rates exclude this cost.
- Uploads use 4,888 KiB/s for uncompressed texels (RGB565 reference) and 41,802 KiB/s for DXT1 blocks. Only transferred bytes count. Other compressed formats remain uncalibrated.

With `sync_to_lcd` enabled on the 4500, window swaps wait for the next LCD refresh after rendering. Explicit frame rate overrides still apply.

## Internal resolution

**Native**, **2×**, **3×** and **4×** control host rasterization. By default,
scaling applies to 320×240 and 240×320. Enable **Apply to all resolutions**
for other sizes. Relaunch to apply changes. A 2× multiplier draws four times
as many pixels. Oversized surfaces stay native.

An active [CPU speed profile](OPTIONS.md#how-cpu-speed-profiles-work) forces
**Native**, including on Gizmondo. The saved multiplier returns at full speed.
Display shaders and 2D filters remain available.

Scaling keeps game controls and touch coordinates unchanged. If performance
drops, lower the multiplier or switch back to **Native**.

## Display size and filters

The frontend fits the rendered image to the display. On Gizmondo the multiplier
also sets a minimum presentation density for non-GLES images without resizing
guest memory. [Filters](OPTIONS.md#presentation-filter) run after rendering.
xBRZ processes pixels on the CPU. SMAA uses the active GL context.
[Display shaders](OPTIONS.md#shaders) receive any SMAA or xBRZ preprocessing.
PocketHLE-Reborn effects run after spatial reconstruction. A Libretro chain replaces
that reconstruction. Each pass samples the preceding image. Only the last
draw rotates the result into the game viewport. The host draws controls later.

[Essentials](../frontends/shared-assets/essentials) uses the same Libretro chain.
A reserved `@` prefix distinguishes bundled IDs from filenames. Desktop and
native exports resolve these through the embedded catalog. Android draws
from the same sources packaged as assets. Only the selected preset is linked.

**Off** adds no display pass or intermediate image. Each Libretro chain
can use up to 64 MiB of intermediate RGBA8 textures. Matching sizes reuse
storage. A replacement can coexist with the old chain until ready.
Both frontends resolve display uniforms when linking. Each pass receives
preset values on its first draw and after a parameter change. Dynamic
uniforms such as `FrameCount` still follow the presented image.

[Tune Shader](OPTIONS.md#shaders) uses the running game's presenter and
depth source. **Original** bypasses the final effect without unloading it.

## FPS and frame limits

| Indicator | What it measures |
| --- | --- |
| FPS | New image identities drawn by the frontend |
| IPS | Changes to the logical RGB565 image. Measuring IPS forces EGL through CPU presentation. |
| CPU | Process time across all logical processors |
| GPU | System-wide activity, including other applications. Restricted counters show **N/A**. |
| RAM | Resident process memory in MiB, including shared pages |

The [frame limit and VSync](OPTIONS.md#emulator-options) use different clocks.
Explicit EGL, GX and DirectDraw presentations follow the selected limit.
Unlimited still groups intermediate GDI updates at 60 Hz.

The .NET CF host limits the frames it publishes while guest timers keep
running. Managed D3DM `CopyVSync` caps publication at 60 Hz or the lower user limit.

<details>
<summary>Frame timing for GDI, DirectDraw and Desktop input</summary>

### GDI frame pacing

A positive limit paces full visible bitmap copies and changed
`BeginPaint`/`EndPaint` transactions. The per-game limit takes precedence.
Partial copies outside a paint transaction, hidden windows and memory-only
draws do not wait. A presentation within a paint transaction pays once.
See the [V-Rally investigation](testing/VRALLY-2026-11-20.md).

### DirectDraw timing and primary frames

`WaitForVerticalBlank` uses a modeled 60 Hz monotonic clock. BEGIN waits for
the next edge and END for its end. Preserve deadlines and arguments across
retry, yielding the main thread to runnable workers and parking a waiting
worker. Keep the API gate free and skip missed deadlines after a slow slice
or parent resumption.

Pace full-primary writable Lock/Unlock and synchronized Flip, even for
unchanged pixels. A vertical wait pays once for the next presentation. Preserve
`DDFLIP_NOVSYNC`. Partial, read-only and off-screen updates do not pay a display
wait. COM views share the pixel lock. Suppress partial primary publication
during scanline copies and readback, publish at Unlock and preserve unlocked
GAPI/direct writes. Track image revisions and completed presentations separately.
[DirectDraw validation](history/VALIDATION.md#directdraw-refresh-and-complete-presentations) ·
[Input delivery](FRONTENDS.md#guest-input-delivery)

### Desktop input and redraws

Desktop coalesces frame notifications and repaints after 100 ms of inactivity.
Touch start, end and cancel wake immediately. Wheel and move redraws can wait
for the next image. Preserve analog values and button transitions.
See [input timing](history/GRAPHICS-EVIDENCE.md#desktop-input-stutter).

</details>

## Renderer implementation

[Host capability detection](../crates/pocket-gles/src/gpu/capabilities.rs)
uses complete extension names. ES 3 provides NPOT textures, 24-bit depth and
the maximum texture level in core. The derivative shader path still checks
its extension on ES. Native fixed-point fetch must also pass the vertex
probe on the current context. Keep that probe with resource initialization.

The software triangle path projects vertices and selects the visible face
before scissoring. Texture gradients use the signed area and the original
projective coordinates. The tests for screen axes and the quotient rule
guard against inverting Y twice or interpolating already divided coordinates.

<details>
<summary>Renderer selection, shared geometry and scaling</summary>

Scaling preserves logical readbacks. GLES 2.0 requires scaled blits to scale
the window framebuffer. PocketHLE-Reborn reapplies scaling on creation, resize and
restore. Stored values 1–7 select native, 2× all, 2× QVGA, 3× QVGA, 4× QVGA,
3× all and 4× all respectively.

A failed managed GLES swap returns false and keeps the last published image.

### Renderer identity

With a [GPU timing profile](HW_PROFILES.md#gpu), GLES 1.x reports the
profile’s `name` through `GL_RENDERER` and `vendor` through `GL_VENDOR`.
Native Direct3D Mobile uses the same name for the adapter description
and reports the profile’s numeric vendor and device IDs when specified.
This includes the GoForce 4500 when Gizmondo speed emulation is enabled.
Without timing, Intel and GoForce retain their GLES driver identities. D3DM also
reports the Intel model when selected manually. Other cases use these defaults.

| Query | Reported value |
| --- | --- |
| GLES 1.x `GL_RENDERER` | Host renderer for the current EGL surface |
| GLES 1.x `GL_VENDOR` | `PocketHLE` |
| D3DM `AdapterDetails.Description` | Active D3DM device, otherwise the managed GLES context or a temporary probe |
| GLES 2.0 `GL_RENDERER` | `Adreno 200 (PocketHLE-Reborn)` compatibility profile |

Without a GPU timing profile, the CPU backend reports `PocketHLE Software Rasterizer`.
Host GL can also run on the CPU, for example through llvmpipe.

### Shared GLES 1.x and D3DM rendering

Each context has separate state. Both APIs share vertex conversion, lighting,
texture stages and rasterization. GLES 2.0 manages its own shaders and buffers.

The Axim reports GLES 1.0 Common-Lite and the XDA Flame reports GLES 1.0 Common.
Other GLES 1.x configurations report Common or Common-Lite according to the calling library.
With point or line smoothing enabled, both backends estimate pixel coverage
on a 4×4 grid and scale alpha before the alpha test. Point sprites stay square.

| Geometry | Native storage |
| --- | --- |
| GLES 1.x static | Cached on a compatible draw until modified or the renderer is destroyed |
| D3DM video memory (pool 0) | Reserved at creation, populated on full upload |
| Client arrays, dynamic GLES, D3DM system memory (pool 1) | Streamed per draw |

Direct vertex access requires one compatible buffer. Indices can be reused
independently when aligned, 16-bit and correctly based. Each renderer allows
1,024 native buffers totaling 64 MiB plus CPU copies. GLES can stream on
allocation failure. Explicit D3DM reservations can fail. Snapshots omit GL handles.

### Native draw shaders

GLES 1.x and D3DM share [`Renderer::draw_inner`](../crates/pocket-gles/src/gpu/mod.rs).
Edits affect the render target and subsequent reads. Software drawing,
guest GLES 2.0 programs and [display effects](#display-size-and-filters)
use separate paths.

The host API `set_draw_override(clip_xy, surface_rgb, material)` replaces
one linked program. Each argument is optional. Three `None` values disable it.

| Argument | Meaning |
| --- | --- |
| `clip_xy` | Replace projected XY before depth mapping. Z and W stay unchanged. |
| `surface_rgb` | Replace RGB after texturing and alpha rejection, before fog, logic operations and blending. RGB clamps to [0, 1]. Alpha stays unchanged. |
| `material` | Restrict both edits to one [signature](#material-matching). |

Material capture and edits require depth-tested triangles, strips or fans.
Normally the projection makes W depend on Z, even with a constant term
(Richard Burns Rally). For pre-projected streams (THPS2), the first triangle
must supply a non-unit W in float or fixed-point positions. This fallback
only reads validated CPU data when scanning or editing. Clip-space vertices,
attachment passes, coverage, NV combiners, the fifth texture unit and explicit LOD ranges
are excluded. Perspective menus and HUDs can match. Edited RGB565 draws use the full
shader and can cost more.

**GoForce 5500** uses the same scene checks but allows NVIDIA combiners
and the fifth texture unit for texture replacement. It keeps the original program,
looks up each sampled image independently and caches hits and misses by
guest name and revision. It uses the GLES 2.0 texture-only key and PNG
format. No draw override, material preview or highlight runs on this profile.

The first two arguments accept trusted single-line GLSL expressions up to
1,024 bytes each. A failed replacement preserves the previous program.
A successful edit survives resolution changes until renderer destruction.

For [graphics packs](../examples/shaders/README.md#game-specific-graphics-packs),
the [session loader](../crates/pocket-session/src/graphics_pack.rs) checks
the file and game ID at launch. Each fixed-function material renderer compiles
a [color transform](../crates/pocket-gles/src/gpu/pack.rs) from validated
numbers only. Missing files and compile failures leave stock rendering active.
Restoring a snapshot recreates the program from the current selection.
Captured pixels remain visible until the game redraws them.

A single matrix rule without a replacement uses a constant transform.
All other packs use one uniform program. If any rule specifies highlights,
the program adds a luminance curve to matching draws before masking.
This uses one extra vec4, with zero gain for plain rules, and no extra
texture reads or passes. Boost and threshold are folded into that vec4.
Disabling the boost alone keeps the curve in the program.
A state and size index rejects unrelated draws before the signature lookup.
The first matching rule in file order wins across active texture units.
At installation, color adjustments fold into the RGB matrix and an offset.
In play, uniforms change only when the chosen rule changes.

**Tune material** reuses the Desktop tuning layout and the uniform program
for one rule. The renderer polls for slider changes only during preview.
**Original** bypasses matching. Leaving the tuner closes its channel and
the next draw removes the temporary override. Existing packs remain isolated.

[Texture replacements](OPTIONS.md#texture-replacement) reuse the winning
rule and its texture unit. The loader decodes PNGs at launch and keeps
RGBA8 mip chains for renderer recreation. Each renderer uploads its own
copies once. The 128 MiB limit covers one set of levels, excluding temporary
buffers, driver overhead and the separate CPU copy. Missing, invalid or
unsupported images fall back to the original texture. Guest storage, render
targets, signatures and snapshots retain their original texture data.

#### Material matching

[`MaterialKey`](../crates/pocket-gles/src/gpu/material.rs) selects one active
texture unit, its texture environment, the alpha-test and blending enable
flags, and the sampled base image. Other units may participate. Different
objects sharing this signature receive the same edit. It cannot infer water,
metal or an individual mesh.

`TextureKey::from_texture` uses width, height, storage format and CRC-32 of
the base level. Retained compressed blocks take priority even after decoding.
Otherwise it uses row-major RGBA8 bytes. Mip levels above the base and sampler
settings are outside the key. CRC collisions are possible. GPU copies and
live render textures are excluded from matching.

The [Desktop inspector](OPTIONS.md#capture-a-route) has two capture modes.

- The 500 ms GLES 1.x scan samples up to 128 signatures and 256 texture
  names in the current context. It skips later revisions. Compressed levels
  above 512 pixels per side or 256 KiB without a smaller usable mip get
  a numbered button.
- Extended capture follows eligible draws across revisions and reused names.
  It retains original base levels or compressed blocks once per texture key.
  The recording budget excludes thumbnails, the preceding capture and the
  [GLES 2.0 live cache](#gles-20-texture-packs).

The UI builds up to three 48×48 thumbnails per repaint. Export encodes PNGs
on a worker. Reimport compares dimensions and SHA-256 of decoded RGBA8 pixels.
Neither operation needs GPU readback. Highlight uses a temporary draw override
and can appear in screenshots. Display shaders run after material edits.

Material programs cache matches by signature. Eligible draws check
state and dimensions before hashing. The first candidate for a guest name
and revision pays for a full scan of the stored bytes. Repeated matches and
misses reuse the result. Dynamic textures can pay again after every update.
Eviction drops the entry. EGL group changes invalidate signatures even
when a replacement skipped the native upload. Replacing the program drops the cache. Neither
keys nor cache modify snapshot data. Matching requires no pixel readback,
decompression or extra rendering pass.

</details>

## Direct3D Mobile

Import a native game normally. PocketHLE-Reborn provides `d3dm.dll` internally.
Native and [managed games](#managed-direct3d-mobile) share the rendering engine.

| Shared feature | Supported formats and behavior |
| --- | --- |
| Textures | Packed RGB and ARGB, A8, P8, A8P8, UYVY, YUY2 and DXT1–5. Subrectangles must respect block boundaries. |
| Mipmaps | Point or linear filtering, per-stage LOD bias and maximum detail. Managed-pool textures support preload and a persistent base level. |
| Depth and stencil | D16, D24X8, D32, D15S1, D24X4S4 and D24S8. Depth precision depends on the renderer. |
| Indices | 16 and 32 bits. Wide indices use the CPU staging path. |
| Presentation | RGB565, optional 2× or 4× antialiasing with discard presentation. |

### Native Windows Mobile 5

The native interface accepts SDK version 120. Lockable RGB565 surfaces accept GDI drawing.

- **Surfaces** — Games can copy, scale, fill or read back images. Texture
  updates transfer the dirty chain, including matching smaller mip levels.
  Copies and scaling use CPU pixels. Rectangular clears use GLES scissoring.
- **Presentation** — Additional windowed swap chains use one display-sized
  RGB565 back buffer each. Copy modes accept source and destination rectangles.
- **Targets** — Desktop GL and OpenGL ES 3 can render into offscreen surfaces
  and texture levels. Switch away from a texture before sampling it. The two
  passes share the GPU image without a CPU copy.
- **Depth and stencil** — Match color and depth dimensions and sample counts.
  Unsupported GPU attachment combinations use software rendering.
- **Reset** — End the scene, unlock resources and release surface and video
  memory references first. System and managed textures survive a successful reset.
- **Snapshots** — [Native sessions](SNAPSHOTS.md#native-direct3d-mobile)
  can resume mid-scene.
- **Vertices** — `ProcessVertices` applies transforms, lighting and the viewport.
  Pre-transformed vertices retain reciprocal W for perspective-correct interpolation.
- **Antialiasing** — Each sample uses a separate GLES pass with its own depth and stencil.
  Reads and presentation combine the samples into a single image.

Guest lock storage and render attachments have separate budgets of 32 MiB
and 64 MiB. [`GetInfo`](https://learn.microsoft.com/en-us/previous-versions/windows/embedded/ms929104%28v%3Dmsdn.10%29)
follows the CE release runtime and returns `S_FALSE` without writing output.
Presentation uses the device window and does not accept dirty regions.

## Managed Direct3D Mobile

For [.NET Compact Framework games](FRONTENDS.md#net-compact-framework-games),
see the feature list below.

<details>
<summary>Supported features, D3DMobile Doctor and resource limits</summary>

| Feature | Supported | Limits |
| --- | --- | --- |
| Display | Windowed or fullscreen, clear, scenes and present | One RGB565 back buffer up to 2048 × 2048 |
| Geometry | Points, lines, triangle lists, strips and fans, world/view/projection, culling | Signed base vertex. Points are non-indexed |
| Meshes | Subsets, materials, spheres, cylinders, adjacency | Full uploads only, one lock per mesh |
| Textures | Embedded images, DXT1–5 DDS mip chains, per-level streams, wrap and clamp | Four stages, up to four UV sets on meshes and raw buffers |
| Texture stages | Select, modulate, add, signed add and subtract for RGB and alpha | Shared textures require matching sampler settings |
| Lighting | [Directional or point lights](https://learn.microsoft.com/en-us/previous-versions/dotnet/netframework-2.0/ms129952%28v%3Dvs.80%29), ambient and diffuse colors | Eight lights |
| Fog | Linear, exponential and squared exponential | Vertex depth or range, pixel Z only |
| Specular highlights | Camera-relative or orthogonal, disabled by default | Untextured geometry only |
| Pixel tests | Depth, stencil, alpha test and blending | Custom targets use non-lockable, single-sample RGB565 or 32-bit color |
| Text | Measurement, clipping, wrapping and grouped text draws | Draw text last. Image sprites are unsupported. |

Before managed `Reset`, end the scene and release video buffers and custom surfaces.

### D3DMobile Doctor

| Capability | When PocketHLE-Reborn reports true |
| --- | --- |
| [`SupportsHardwareRasterization`](https://learn.microsoft.com/en-us/previous-versions/windows/embedded/ms907700%28v%3Dmsdn.10%29) | The active driver is recognized as hardware accelerated |
| `SupportsHardwareTransformAndLight` | Same check, plus active transform and lighting uniforms |
| [`SupportsVidVertexBuffer` and `SupportsVidIndexBuffer`](https://learn.microsoft.com/en-us/previous-versions/windows/embedded/ms907744%28v%3Dmsdn.10%29) | Hardware rasterization with native buffer support |
| `SupportsPositionalLights` | Always, including software point lights |

Hardware detection uses driver strings. The driver decides physical memory
placement. See [buffer reuse](#shared-gles-1x-and-d3dm-rendering).

**Recovery.** A full color and depth clear (color only without depth) allows
software rendering after GPU loss. Existing buffers remain writable through
their CPU copies. New video-memory allocations require host GL.

### Managed resource limits

| Resource per device | Count | Storage or format |
| --- | --- | --- |
| Decoded textures | 256 | 64 MiB including generated mips |
| Meshes | 256 | Separate 64 MiB including uploads and replacement tables |
| Typed vertex buffers | 256 | 65,536 vertices per buffer, 262,144 total |
| Raw vertex and texture streams | 256 combined | 16 MiB of declared sizes, whole-buffer or whole-level write locks |
| Standalone index buffers | 256 | 1,048,576 indices total |

A short stream write leaves the lock open. Index updates preserve mesh subsets
and must stay within their vertex ranges. Adjacency stops after eight million
comparisons.

Startup and pointer release allow four million instructions. Frame and timer
callbacks allow 500,000. Each callback has 500,000 allocation units.
See [sample tests](#managed-rendering-tests).

</details>

## Authority and lifetimes

<details>
<summary>Frame ownership, overlays and Android presentation</summary>

- Preserve CPU/GPU authority epochs, immutable snapshots, leases and ready/done
  fences. Never overwrite a leased texture or display a stale image after a
  newer CPU mutation.
- Desktop uses a latest-image mailbox rather than an accumulating frame FIFO.
  Superseded images release outside its lock. The native pool is bounded to five
  slots. Bounded queueing and bounded resource storage are separate requirements.
- ARM identity virtual-TLB mapped GAPI can retain a deferred data provider.
  Real data reads and partial writes materialize. TLB maintenance FETCH requests
  must not read pixels or promote pending data into executable memory.
- Real GDI writes invalidate older GPU authority and update mapped guest data
  before guest execution resumes. Unsupported memory layouts/backends use the
  established eager path.
- Empty, hidden or unchanged native/control paints do not constitute CPU writes.
  Preflight visible content and generation changes before acquiring cpu_mut.
  This includes the generic hidden-control repaint correction used by Q3CE.
- Finish the worker before closing the UI share group. Preserve parent/child
  context restoration, EGL surface lifetime and restart behavior.

Deferred bitmap deletion keeps guest DIB pixels alive while a live or saved DC
selects the bitmap. Xrick's SDL GAPI path deletes the paint bitmap before its DC.
Reclaim both after the last selection. Preserve stock and borrowed DirectDraw
ownership. Pending deletions are saved in GDI field version 2.

### Shell popup composition

On Pocket PC, `SHCreateMenuBar` treats the background color and the software
input panel (SIP) button independently. `SHCMBF_COLORBK` reads `clrBk` only
from the 36-byte structure. `SHCMBF_HIDESIPBUTTON` hides the keyboard button.
`SHFullScreen` uses its own flags to control button visibility.

Popups and the SIP use a temporary CPU copy. Closing a menu reveals the
unchanged guest image. `presentation_menu_handle` suspends shared handoff
on both frontends. Owner-drawn menus borrow item data and use bounded
memory DCs. The `menu_drawing` record retains measurements and callbacks
until the menu closes or its thread exits.

DirectShow restores the latest decoded image after a framebuffer revision or
authority change. Foreground topmost windows clip the video. Repainting
neither advances playback nor requests another decoded frame.

### Android shared GLES presentation

- Retain the EGL root across surface recreation. Join all session and child
  jobs before closing native metadata and destroying the Java root.
- Take the immutable publication before CPU scans. JNI passes a 28-byte
  geometry/token descriptor. Sample only inside the synchronous fence scope.
- Release consumer guards and local objects on teardown. Keep the last image
  available for recreation. A transport failure can force CPU refresh without
  advancing the guest counters.

`GPU_SHARED` uses the same [display shaders](../frontends/shared-assets/shaders)
as Desktop. Software, xBRZ, IPS,
composition and pool pressure can require CPU presentation.
See [Android transport checks](history/GRAPHICS-EVIDENCE.md#android-shared-presentation).

### Android RGB565 uploads

JNI header `-3` carries logical dimensions and frozen backlight followed by
two little-endian bytes per pixel, top row first. ES3 converts R16UI to RGBA8
with exact RGB565 expansion and brightness before filtering. xBRZ and failed
integer conversion use CPU expansion. Higher-density images retain RGBA.

</details>

## EGL surfaces and shared objects

<details>
<summary>Surface formats, GLES 2.0, textures and driver-specific behavior</summary>

| GLES 1.x profile | Auto | Forced RGB565 | Forced RGBA8888 | Max pbuffer side |
| --- | --- | --- | --- | --- |
| Generic and Companion | RGB565, RGBA8888 | RGB565 | RGBA8888 | 1024 |
| Gizmondo GoForce 4500 | RGB565 | RGB565 | RGB565 | 1024 |
| GoForce 5500 | RGB565, RGBA8888, color pbuffer | RGB565 | RGBA8888, color pbuffer | 1024 |
| Intel 2700G | RGB565 (single, 2×, 4×) | RGB565 (single, 2×, 4×) | RGBA8888 | 2048 |

RGB565 and RGBA8888 support windows and pbuffers. Only non-Intel RGB565
also supports native GDI pixmaps. Gizmondo readback alpha remains 255.
The GoForce 5500 color pbuffer is an extra depthless RGBA8888 configuration.
The shared budget is 4,194,304 pixels, counting the resolved image and
every sample plane. A 4× image therefore costs five times its area.

Use the stored handle for allocation and snapshot validation. Display-local
IDs 2 and 3 identify Intel 2× and 4× configurations in RGB565 mode, but
also identify RGBA8888 and the color pbuffer in other catalogs. A parked
image need not be available on the current display.

Fix the catalog before the first `eglInitialize`. Preserve it across
reinitialization and parent suspension. Filter requests before sorting
and truncating. Prefer more bits in requested nonzero color components,
then smaller color buffers, fewer samples and lower configuration IDs. Reject incompatible
pairs with `EGL_BAD_MATCH`.

EGL share groups own named textures, buffers and NV program bodies. Bindings,
constants, enables and texture object zero are local to each context. Bound
objects survive name deletion while another context retains them. Namespace
ownership moves only at context switches. Draws do not acquire a shared lock.

Surface renderers retain native texture uploads for live nonzero object
identities within the same group. Existing image-revision and mip/filter checks
still update changed images. On a shared-context switch, prune unlinked objects
and invalidate the surface's cached object zero. Crossing unrelated groups or
an implicit/no-context boundary clears those surface caches: equal numeric IDs
and revisions must never alias across namespaces. Cache maintenance runs with
the owning native context current and is distinct from guest glDeleteTextures(0),
which remains ignored. Useful images stay resident longer, increasing possible
VRAM use. Orphan/group/renderer cleanup remains required. Immutable snapshots,
reader fences and GPU/CPU pixel authority are separate contracts and unchanged.

### EGL window recreation

Only live surfaces reserve windows. Keep a deleted current surface's backing
until a successful switch. Recreate with a fresh handle. Ordinary profiles
reject duplicate live windows. The Gizmondo driver reuses the live handle.

### Preserve the selected EGL color precision

| Path | Color handling |
| --- | --- |
| Software or GPU readback | Keep RGBA presentation alongside logical RGB565, even at 1×. |
| Shared texture | Preserve RGBA or expand RGB565 according to the actual attachment. Apply backlight before filters. |
| Screenshots, recordings and CLI display captures | Use presentation pixels. Logical memory captures and IPS still use RGB565. |
| CPU drawing | Invalidate older GPU images. Menus, SIP and video can use a 16-bit composite until the next EGL swap. |

Keep display alpha opaque. See the [RGB565 fixture](history/GRAPHICS-EVIDENCE.md#rgb565-snapshot-fixture-correction).

### Optional window depth

Shared window swaps can copy raw depth on the GPU before the GLES 1.x
discard or from the GLES 2.0 default window. The request belongs to the host
share group and defaults to off. A linked effect or preset pass with an
active `u_windowDepth` sampler requests depth for subsequent shared frames.
Unit 1 supplies the same original depth through all passes, regardless of
intermediate scaling. A missing attachment bypasses the whole preset and
restores the selected filter for that frame. The first compatible
frame activates it without relinking. Desktop retains the matching lease
for redraws. Android passes both names within the same JNI callback.
`SharedFrame::with_textures` lends both images under one fence pair, at the
same physical size and orientation. Sample red for window Z. Projection,
depth clears and HUD writes can prevent interpreting it as scene distance.

The copy budget allows 64 MiB per pool divided equally across five slots
at four bytes per pixel. Oversized frames stay color-only. A failed depth
copy disables further attempts for that pool. CPU uploads, D3DM resolves
and guest texture copies carry no depth.

### GLES 2.0 texture packs

[Capture](OPTIONS.md#material-inspector-desktop) is opt-in for one launch.
The live cache retains up to 128 original base uploads within 64 MiB per
context. [Extended recording](OPTIONS.md#capture-a-route) starts with these
uploads and collects subsequent eligible uploads even after the cache fills.
It can include textures that have not yet appeared on screen.

Supported inputs are complete, tightly packed 2D RGB8, RGBA8 and ATC uploads
up to 2048 pixels per side. The key uses dimensions, GL format and CRC-32 of
the original level-zero bytes before ATC decoding. Cubemaps, framebuffer
targets and partial updates are excluded. Deleting or redefining a texture
invalidates the previous match. Rejected calls and empty subimage writes
leave it intact. Reading sampler parameters does not invalidate the sampler.

Desktop [previews](OPTIONS.md#material-inspector-desktop) require capture
with the pack off. **Highlight** binds magenta for four seconds. **Tune
material** uses one draft image scaled once to fit 256 × 256. Presentation
coalesces slider events and applies changed values at most 15 times per
second. The preview uses the PNG color transform and GPU-generated mipmaps.
Bypass or closing the editor restores guest textures. Losing the last
matching capture ends tuning on the renderer.

During normal play only matching pack PNGs add replacement bindings.
The host texture uses the pack's generated mip chain and the game's
filter and wrap modes. Guest bindings are restored after each draw.
Snapshots keep the original images. Restore rebuilds the unit bindings
and framebuffer exclusions. Textures need a fresh upload to match again.
With capture and packs off, no pixels are retained or hashed for this feature.

### Generic OpenGL ES 2.0 programmable rendering

Display presets operate on the final window image. A game that renders
into an offscreen framebuffer and then copies color to the window can
leave window depth unrelated to the scene. The fixed-function material
inspector cannot identify the samplers used by a guest program.

The profile dispatches 142 core entry points. Host GLES compiles GLSL ES.
Desktop adapts supported sources to GLSL 1.20 and preserves `GL_ES` as 1.
No shader binary formats are advertised. EGL reports RGB565, 16 depth bits
and 8 stencil bits.
The native window uses RGBA and DEPTH24_STENCIL8. GL queries the bound
framebuffer, which can therefore report 24 depth bits.

- Keep buffer objects and textures in native storage. Validate client arrays,
  bound vertex reads using element data and upload changed spans only.
- Submit supported ATC blocks directly. Decode other full uploads to RGBA.
  Compressed subimages require host format support.
- Window swaps copy into leased textures. Guest `glReadPixels` reads the
  bound framebuffer with pack alignment. Framebuffer copies stay native.

For Electopia use `--gles2 --screen 800x480` or the `--adreno200` alias.
See [measured sequences](history/VALIDATION.md#electopia-and-glbenchmark-optimization-validation).

### Persistent programmable checkpoints

Explicit checkpoints read live EGL resources and rebuild them on their owning
context thread. See [graphics checkpoint ownership and restoration](SNAPSHOTS.md#graphics-and-performance)
for attachment identity, uniform locations and ES transfers.

### Native fixed-point vertex attributes

Validate exact 16.16 fetch against float conversion once per renderer.
On failure or an inconclusive result, convert fixed components to float
before upload. Preserve strides, VBO bindings, clipping and indexing.

### PVRTC texture capability

The generic and Intel profiles expose `GL_IMG_texture_compression_pvrtc` on both renderers and all four PVRTC1
RGB/RGBA 2/4 bpp formats. Accept whole levels including small mips. Reject
partial rectangles. Decode to RGBA when native support is unavailable.

### Intel 2700G driver

The Dell Axim X51v driver exposes two texture units, 2048×2048 textures
(levels 0–10), a 1024×1024 viewport and 24-bit depth. Both renderers support
the six IMG texture environment modes and direct DOT3 RGBA. The driver
rejects ARB COMBINE and vertex program matrices. Use the 102 direct
Common-Lite exports. `eglGetProcAddress` returns null.

The IMG power extension reports lost renderers without invalidating intact
contexts on pause.

For 2× or 4× antialiasing, request an RGB565 window or pbuffer with
`EGL_SAMPLE_BUFFERS=1` and `EGL_SAMPLES=2` or `4`. Query the counts through
EGL. The X51v driver rejects the corresponding `glGetIntegerv` queries.
`GL_MULTISAMPLE` toggles sampling. `glSampleCoveragex` retains its parameters
without applying an unverified coverage mask.

Both renderers use a 2×1 or 2×2 grid at guest resolution, with independent
color and depth per sample. [Direct3D Mobile](#direct3d-mobile) shares the
projection shift and color averaging but uses its own sample positions.
All planes and the resolved image count toward the EGL limit of 4,194,304 pixels.

### Intel 2700G depth-bias model

Ignore slope, arithmetic-shift signed 16.16 units and clamp the magnitude.
Apply the constant in primitive-input space. Native GL calibrates its offset
step once per renderer and depth format on first use.

### Intel 2700G projected depth

Both renderers divide clip Z by W, map the result through the depth range
and interpolate window depth linearly across triangles. A fragment that
fails the guest depth test cannot update color. Only an explicit
`GL_POLYGON_OFFSET_FILL` enables the constant bias described above.

Four-component `GL_FIXED` positions can already contain rounded depths.
Two vertices with the same W can have different Z values. Reconstructing
depth from reciprocal W would erase that distinction. If a projected
decal crosses its backing surface in the submitted data, parts of it
can remain hidden.

### NV combiner execution

Gizmondo and GoForce 5500 expose `GL_NV_combiner_program` to the whole
session, including dynamically loaded libraries. Driver selection does
not depend on strings in the executable or on timing emulation.

| Driver | Fixed units reported | Image units | Coordinate sets | Max texture |
| --- | ---: | ---: | ---: | ---: |
| Gizmondo 3200 | 4 | 4 | 4 | 1024 |
| 4500 companion 3700 | 4 | 4 | 4 | 256 |
| 5500 combined / split | 4 / 2 | 5 | 8 | 1024 |

The 3200 row describes emulator limits. The 3700 and 5500 values come from
the WinCE drivers. A companion exporting `glEGLImageTargetTexture2DOES`
identifies the split SC15 driver. Both 5500 versions accept five textures.
Native rendering uses four, six or eight coordinate sets according to host
limits. The software renderer supports the full profile.

- **4500** supports BGR/BGRA transfers and the SDK's NV alias for EXT DXT1.
  The 3700 driver routes `eglSwapIntervalNV` to the standard call at interval one.
- **5500** reports GLES-CM 1.0 and EGL 1.2. It adds DXT3/5, OES buffer
  objects, texture rectangles with per-texture crops, NV attribute stacks
  and residency queries. Live objects keep backing storage without simulated
  eviction. Buffer mapping fails as on WinCE. Both SC15 drivers report 1 MHz
  for `EGL_NV_system_time` but return 32-bit millisecond ticks.
- **3700 and 5500** enumerate ten palettes then DXT1 RGB and any additional
  S3TC formats. Direct DXT1 RGBA uploads still work. Both expose the NV stack
  procedures. On the default WinCE display a valid null-window request
  returns `EGL_BAD_ALLOC`. No substitute surface is created.

PocketHLE does not expose `GL_NV_render_alpha_to_green` (3700),
`EGL_NV_alpha_mask` (combined 5500) or EGL image sharing (split 5500).
The image entry point above is used only to identify the driver.

GoForce uses Z16 on surfaces with depth. For opaque RGB565 writes with
`GL_DITHER` enabled, both backends approximate the hardware pattern with
a 2×2 ordered matrix at guest resolution. Blending and logic operations
bypass this approximation. The exact silicon pattern is unknown.

For a generic GLES1 session, opt in to AR10 with
`POCKETHLE_EXPERIMENTAL_NV_COMBINER=1` before launch. This also requires
an imported companion `libGLES_CM.dll` exporting `eglSwapIntervalNV`.
PocketHLE reads its export table without running the DLL. The seven NV
combiner procedures are resolved through `eglGetProcAddress`.

Binding a new nonzero name creates a program. Target `0x890A` accepts
binary format `0x890B`. After the four-byte magic,
one byte selects the result register (high two bits) and stage count (low
six bits). Each stage occupies 21 bytes. Supported operations include paired
products and sums of products. Unsupported encodings fail at upload without
replacing the bound program. Native rendering caches shaders and software
evaluates the same decoded operations.

| Program | Limits |
| --- | --- |
| AR10 (GoForce 4500 driver 3700) | Up to four stages, four coordinates, four constants and two temporaries. RGB arrays, signed quarter units up to ±1.75 and output saturation. |
| AR11 (GoForce 5500 only) | Up to twelve stages, eight coordinates, signed quarter-unit literals, additional registers |
| Five or six coordinates | Requires ten attributes, ten varying vectors and six fragment texture units |
| Seven or eight coordinates | Requires twelve attributes, twelve varying vectors and six fragment texture units |

Both drivers truncate uploaded constants to a signed magnitude with eight
fractional bits. PocketHLE models register writes on the same grid, rounding
to the nearest 1/256 (ties away from zero) after the operation and explicit
saturation. Products are compared before rounding. Unclamped AR11 values
can exceed 2. This is a shared software and GPU approximation. The 5500
manual specifies a 40-bit color pipeline but does not define rounding.

AR10 selector `0x73` is interpreted as a comparison of two products
(`a*b <= c*d`). The equality case still needs a hardware reference.
Coordinate selectors 0–7 and 8–15 select x and y independently. An AR10
sample using selectors 16–19 is accepted only when its result cannot
affect the output. Other unsupported selectors and unavailable sets fail.
Fragment rejection writes neither depth nor
color. GoForce 5500 supports AR11 coordinate routing and co-issued texture
alpha reads. Coordinate-only inputs require no sampler or LOD preparation.

Framebuffer reads use a conservative channel-dependency mask computed at load.
When a draw cannot write a sampled channel, the native renderer batches it and
reuses its destination copy while those channels are valid. Each draw
invalidates the channels it can write. Color clears, surface reallocation,
native pixmap uploads and checkpoint restores invalidate the whole copy.
RGB565 has no writable alpha channel. True read/write hazards and logic
operations still capture the destination per primitive, preserving depth,
blending and color masks.

</details>

## DirectDraw surface interfaces

<details>
<summary>Surface layouts and dispatch rules</summary>

The CE Surface5 IID covers two layouts. A query from retained Surface4 starts
with compact slots. Both views share pixels and use separate vtables.

| Layout | Descriptor | Primary flag | Slot 7 | Lock |
| --- | --- | --- | --- | --- |
| Compact | 108 bytes | `0x40` | Flip | 19 |
| Retained | 124 bytes | `0x200` | BltFast | 25 |

Both layouts support one back buffer. `EnumAttachedSurfaces` passes the
matching descriptor and a reference to the callback. The caller must release
that reference. Drawing to the back buffer becomes visible on `Flip`.

A writable 124-byte result with null RECT/event and WRITEONLY identifies
retained Lock even with uninitialized `dwSize`. Write exactly DDSURFACEDESC2.
Retained Unlock uses slot 32, AlphaBlt 45 and OFFSCREENPLAIN flag `0x40`.
Validate the BltFast source in r3, coordinates and flags before copying.
A window handle and cooperative flags identify legacy SetCooperativeLevel
at DirectDraw slot 20. See [dispatch evidence](history/VALIDATION.md#directdraw-startup-and-compact-versus-retained-dispatch).

</details>

## Native window repaint and GAPI presentation

<details>
<summary>Repaint rules, drawing threads, GDI and image decoding</summary>

Respect USER window order and the topmost group. Keep covered regions
pending until exposed. Invalidate newly shown windows once. While a window
holds a GAPI draw pointer, message polling must not generate idle paints
for it. Explicit paint requests still apply.

A `GXEndDraw` inside dispatched `WM_PAINT` publishes pixels without a second
wait or frame count. Preserve the dispatched message ID across waits and
snapshots. Nested timers and ordinary draws keep normal pacing.

PocketHLE-Reborn models standalone VGA and WVGA PocketPC/WinMobile screens at 192 dpi.
[Windows Mobile compatibility scaling](https://learn.microsoft.com/en-us/previous-versions/bb416287(v=msdn.10))
applies to executables targeting subsystem 4.20 or earlier unless they set
`CEUX/HI_RES_AWARE`. They see 96 dpi for window metrics, pointer input and
GDI. From subsystem 4.21 onward these use native coordinates. GAPI and
`GETRAWFRAMEBUFFER` always use panel pixels.

### GAPI drawing threads and retained-pointer publication

Only the acquiring thread can publish an active retained pointer through
message polling or nonzero sleep. Suppress CPU-slice polling during a draw.
`GXEndDraw` publishes the finished image. `GXSuspend` keeps the mapping,
pauses publication and temporarily releases key capture. While suspended,
begin returns NULL and end returns zero. Resume restores drawing.

### GDI drawing and colors

| Operation | Contract |
| --- | --- |
| `SetSysColors` | Validate the batch, update stock brushes in live and saved DCs, notify top-level windows and repaint. |
| `GetNearestPaletteIndex` | First minimum squared RGB distance in the supplied palette. Invalid handles return `CLR_INVALID`. |
| `GetNearestColor` | Resolve indices through the selected palette and return expanded RGB565 as COLORREF. Invalid queries return `CLR_INVALID`. |
| Pattern brushes | Copy the bitmap and repeat from the saved DC origin. Monochrome zero uses text color and one uses background color. |
| Indexed DDBs | Keep WORD-aligned indices. Blits use the source palette and brushes use the destination palette. |
| Frames and focus | Respect clipping, validate BF_ADJUST before writing and XOR focus outlines. Unsupported flags and diagonal edges fail. |
| Image-list drag | Copy into a temporary system list. Apply alpha and invert masks over the final desktop. |

Clip queries change no pixels. Empty draws acquire no CPU write authority.
See [CreatePatternBrush](https://learn.microsoft.com/previous-versions/ms959964(v=msdn.10)),
[SetBrushOrgEx](https://learn.microsoft.com/previous-versions/ms961460(v=msdn.10)),
[DrawEdge](https://learn.microsoft.com/en-us/previous-versions/windows/embedded/aa452968(v=msdn.10))
and [EndDeferWindowPos](https://learn.microsoft.com/en-us/previous-versions/windows/embedded/aa453037(v=msdn.10)).

### Native image-decoder dependencies and zlib streams

Keep the same zlib provider throughout a stream. HLE supports `crc32` and
`inflateReset`. Guest inflate uses a bounded miniz_oxide window and respects
each output boundary. General flate2 consumers use zlib-rs.
See [decompressor checkpoints](SNAPSHOTS.md#live-decompressor-checkpoints).

</details>

## Validation and compatibility boundaries

<details>
<summary>Test commands, managed samples and desktop color capture</summary>

Compare the same binary, scene, resolution, settings and driver. Measure
submission, rendering and displayed images separately. Capture can stall a
frame. See [HARDWARE DIAG](../tools/hardware-diag/README.md) and
[implementation history](history/IMPLEMENTATION-NOTES.md#history-gpu).

### Native Direct3D Mobile tests

Run `cargo test --locked -p pocket-winceapi --lib d3dm::` for COM lifetime,
surface transfers, palettes, transforms, swap chains and indexed drawing. Append
`-- --include-ignored --test-threads=1` to exercise video buffers, offscreen
stencil tests and mid-scene restore on desktop GL and, on Unix, OpenGL ES 3.

### Managed rendering tests

Run the default suites first. On a host with desktop GL and GLES available,
the second command also tests native buffers, renderer loss and recovery,
and the shared fixed-function renderer. Set `POCKETHLE_NETCF_TEST_GPU=1`
to run the dual-backend D3DM tests on host GL as well. Test managed device
restore with `cargo test -p pocket-netcf --lib d3dm::snapshot -- --include-ignored`.

```sh
cargo test --locked -p pocket-gles -p pocket-d3dm -p pocket-netcf
cargo test --locked -p pocket-gles -p pocket-d3dm --lib -- --include-ignored --test-threads=1
```

For each managed test set the indicated variable to the executable path.
Use `POCKETHLE_NETCF_TEST_GPU=1` to require host rendering in graphics tests.
Replace `adapter_diagnostics` with the desired filter.

```sh
cargo test --locked -p pocket-netcf adapter_diagnostics -- --ignored --test-threads=1
```

| Variable | Test filter |
| --- | --- |
| `POCKETHLE_DOCTOR_EXE` | `adapter_diagnostics` |
| `POCKETHLE_DRIVERS_EXE` | `driver_information_dialog` |
| `POCKETHLE_D3DM_SAMPLES` | `landscape_samples_relaunch` (directory with all eight SJ samples, silent Lights) |
| `POCKETHLE_MATRICES_EXE` | `animated_triangle` |
| `POCKETHLE_TEXTURE_EXE` | `textured_strip` |
| `POCKETHLE_LIGHTS_EXE` | `directional_lighting_survives` (four dialogs) |
| `POCKETHLE_LIGHTS_SILENT_EXE` | `directional_lighting_without` (no dialogs) |
| `POCKETHLE_MESHES_EXE` | `indexed_mesh_animates` or `embedded_mesh_loader` |
| `POCKETHLE_LIGHTING_EXE` | `animated_lighting_uses` |
| `POCKETHLE_FRACTAL_EXE` | `indexed_terrain` |
| `POCKETHLE_BILLBOARD_EXE` | `sorted_billboards` |
| `POCKETHLE_TEXT3D_EXE` | `formatted_text` |
| `POCKETHLE_VIEWER_EXE` | `sensor_viewer` |
| `POCKETHLE_DRIVING_EXE` | `driving_session` (keep the adjacent `data` directory) |

### Paired color capture (desktop diagnostics)

Set `POCKETHLE_COLOR_CAPTURE` to an output directory. Create an empty
`capture.request` there for each pair. A completed onscreen EGL swap consumes
the request at most once per second.

| Output | Contents |
| --- | --- |
| `.render.png` | Logical RGBA readback with the attachment's actual precision |
| `.presentation.png` | Display conversion and backlight before filters, rotation and overlays |
| `.json` | Dimensions, format, backend, requested dithering and presentation count |

Compare at 1× with neutral brightness and no filter.
See [paired capture results](history/GRAPHICS-EVIDENCE.md#paired-color-capture-and-rgba-precision).

</details>
