# Graphics, presentation and performance

This is the current graphics guide. Older rasterizer milestones, regression
investigations and historical test counts are retained in
[implementation notes](history/IMPLEMENTATION-NOTES.md#history-gpu), not as current
feature switches or universal compatibility claims.

## Rendering and presentation

The guest CPU still executes application logic and WinCE API calls. Host GPU
rendering moves supported transforms, lighting, rasterization and texture work
to the native backend; guest memory validation, unsupported format preparation
and dispatch remain CPU work. Software GLES is a separate supported backend.

Desktop and Android record the GLES 1.x backend preference at launch.
The first successful guest EGL initialization activates the requested host
renderer with the configured internal resolution. GDI and GAPI applications
that never initialize EGL avoid that renderer. GLES 2 has its own context
lifecycle. The frontend still uses its presentation context for upscaling
and filters on both uploaded frames and shared textures. A pending GLES
preference survives child-process suspension and snapshot restoration.

Shared presentation passes an immutable GPU image to a compatible UI consumer.
It avoids the normal CPU pixel readback/upload round trip when that path is
available. CPU presentation remains necessary for real CPU/GDI composition,
unsupported sharing or layouts, recording/readback requests and software paths.
A CPU_UPLOAD log does not by itself mean software GLES rendering. A shared
publication already consumed is not a new image to publish again.

DirectShow reuses the latest decoded image when a window repaint changes
the framebuffer before presentation. The check covers both the framebuffer
revision and its authority epoch, so a compositor repaint without a frame
notification can still refresh the video rectangle. This does not advance
the decoder or the playback clock. A visible foreground topmost window clips
the video in the area it covers. When the window closes, DirectShow can restore
that part of the latest video frame without waiting for the decoder.

Do not describe all presentation as synchronous readback or claim every frame is
zero-copy. The correct path depends on pixel authority and the consumer.
Initialization failure may select software; runtime GPU failure must be reported,
not silently hidden by continuing with stale software depth or color state.

## Managed Direct3D Mobile

`pocket-netcf` resolves external signatures and owns managed lifetimes.
`pocket-d3dm` implements a single device, triangle lists and
strips, left-handed transforms and optional depth testing. Depth format 24
selects the renderer's depth buffer. Precision depends on the backend. The device
uses an independent `pocket-gles` context. It remaps clip depth before drawing.
`Present` publishes an RGB565 frame through the managed host path. GPU rendering
therefore includes a readback. A session cannot mix EGL and D3DM contexts.
Device creation accepts a live managed control or its handle. Fullscreen
presentation requires an explicit RGB565 back buffer up to 2048 × 2048.
The managed host scales a differently sized buffer to the guest screen
with nearest-neighbor sampling before composing controls. The device
accepts one back buffer, default interval, no multisampling and no flags.
Windowed presentation accepts discard and full-frame copy with vertical
synchronization. For the latter, the host approximates retrace by limiting
publication to 60 Hz or the lower configured frame rate. There is no physical
scanout synchronization.

`PositionColored` and `PositionNormalColored` supply unlit diffuse ARGB.
The latter retains normals across buffer locks. `PositionNormal` and
`PositionNormalTextured` supply XYZ and normals, with UVs on the latter.
`PositionTextured` and `PositionColoredTextured` carry one UV pair without
normals. The latter modulates the texture with diffuse ARGB.
Up to eight directional lights use the renderer's per-vertex lighting path
with ambient and diffuse material colors. D3DM light directions describe
rays in world space. The device reverses them and applies the view transform
at draw time. The virtual adapter reports no guaranteed hardware acceleration
and no positional lights. Managed light properties are staged until update or
enable. This allows an application to select a directional light after checking
device capabilities. Committing a point or spot light fails.

`TextureLoader.FromStream` reads embedded images through the bounded managed
image decoder or a single-level 2D DXT3 DDS decoder. Textures can have
non-power-of-two dimensions. Stage zero supports perspective-correct UVs,
point or linear minification and magnification, optional linear mip filtering,
and independent wrap or clamp addressing. The device retains its bound texture
across collections. The 64 MiB limit covers up to 256 decoded RGBA textures
including space for mip levels generated on demand. Replacing a texture
counts its new storage once against this limit. Conversion temporarily
retains the old version until the replacement succeeds. A texture belongs
to its creating device even when another context uses the same GLES name.

Stage zero can select texture alpha or preserve incoming alpha. The device
supports alpha testing, source and destination blend factors 1 through 10,
and independent depth writes. Managed code can sort an `ArrayList` with its
own comparer before submitting translucent geometry.

Managed code can read embedded mesh data through seekable resource streams,
decode little-endian values and UTF-16LE names, and populate attribute ranges
and materials. Specular color and sharpness are retained but do not contribute
to lighting yet.

Meshes support XYZ with normals, one UV pair or both. Lighting without
normals is limited to ambient light. The managed adapter accepts full sequential
vertex and 16-bit index uploads, one lock per mesh, and a face ID array on
attribute unlock. Typed locks expose full position/normal, position/UV or
UInt16 index arrays. Position/normal vertices contain two sequential Vector3
fields. Position/UV vertices use the 20-byte `PositionTextured` layout. Stream
locks are write-only. Partial updates are unsupported.
A complete upload replaces the previous data only after validation. The attribute
table must cover every face in order, agree with face IDs and contain every
referenced vertex within its declared range. `DrawSubset` reuses the converted
indices. Each device allows up to 256 meshes within a separate 64 MiB budget
that includes space for uploads and replacement tables.

Mesh operations include sphere and cylinder construction, adjacency by
position within a tolerance and combined compaction and vertex cache
optimization for a single subset. The optimizer visits neighboring faces
together and remaps vertices in order of first use. Adjacency generation
stops after eight million candidate comparisons.

Standalone vertex streams accept float XYZ or signed 16.16 XYZ with one
float UV pair (FVF 0x101). Texture streams accept a single RGB565 level
with two bytes per pixel and no row padding. Both use full, write-only
locks. A complete upload is required before unlock. The device limits
these resources to 256 identities and 16 MiB of packed data in total.
Vertex conversion and texture upload finish before replacing the
previous data. A short write leaves the stream open for completion. An
exhausted stream closes even if validation fails. A new lock can retry the
upload and any previously published data remains usable in the meantime.
Drawing from a locked buffer is unsupported.

Standalone index buffers accept full Int16 uploads in system memory.
`DrawIndexedPrimitives` supports solid triangle lists with a zero base vertex.
It checks the index slice and the declared vertex range before drawing.
Each device allows 256 standalone index buffers and 1,048,576 indices in total.

`Font` accepts a drawing font or a copy of a managed `FontDescription`.
The kernel font resolver selects glyphs and substitutes unavailable faces.
`Font.MeasureString` supports an initially empty rectangle with default
formatting and updates the caller's rectangle using the same font metrics.
`Font.DrawText` draws opaque text at a point, at integer coordinates or
inside a rectangle. Rectangle formatting supports clipping, `NoClip`,
space-delimited word wrapping and eight-column tab expansion. Complex
script shaping and bidirectional layout remain unsupported.

The first text call resolves the scene to a private RGB565 buffer.
Subsequent calls draw there until `Present`. A single active `Sprite`
can group text calls between `Begin` and `End`. The text pass accepts
`AlphaBlend` and `SortTexture` flags and preserves order on the shared
overlay. It does not implement image sprites. Font and sprite reset
notifications validate live resources outside a scene. Neither resource
owns volatile GPU data. Clears and geometry after text are unsupported.

For managed D3DM applications, the host allows up to four million instructions
for startup and pointer release to accommodate procedural geometry. Frame and
timer callbacks retain the 500,000 instruction limit. For assemblies that
reference both GLES and D3DM, D3DM takes priority for detection and the
startup budget regardless of metadata order. The shared allocation
budget is 500,000 units per callback. During bulk setup with a live D3DM
device, a zero-filled byte array costs one unit per four bytes, rounded up.
Other arrays retain the per-element charge. Mesh stream uploads charge one
instruction per four bytes. Resource reads still charge per byte.

Managed applications can enumerate the virtual adapter and query its caps
without creating a device. The adapter reports the guest display size, one
RGB565 mode, a refresh rate of zero (unspecified), and the package version
as the virtual driver version. It has no PCI identity. Direct calls and
property reflection share the same capability table. Reflection covers the
adapter ordinal, device, vertex processing, surface and alpha comparison
groups and their implemented flags. Alpha comparison exposes all eight
functions from Never through Always. The adapter reports no guaranteed
video memory for vertex or index buffers. A missing property is omitted
from enumeration and differs from an explicit false result.
This describes the emulated device, independent of host GL acceleration.

In a managed tree view, tap a row to select it or its expander to show
children. The bottom arrows scroll long labels and lists. Drag the divider
and release to resize adjacent docked panes. Only top, left and fill docking
and a single level of menu commands are supported. A session can hold up
to 4,096 tree entries including view roots, with 1,024 UTF-8 bytes per label.

Managed HTC sensor wrappers linked into the guest can read the existing
accelerometer and subscribe to navigation ring rotation. The adapter checks
the wrapper types, method signatures and SDK imports. It handles the managed
interface directly. It does not expose a native HTC driver, registry
notifications or a window procedure hook. With a ring listener, Pocket PC buttons
P1 and P2 supply opposite wheel steps. A wheel delta of 120 maps to 1/16
turn. The first event has no measured rate. The guest controls
camera filtering and zoom. Synchronous managed sleep is limited to 100 ms
in total per callback, including a minimum charge of 1 ms for a yield.

Native COM entry points, fog, multiple texture stages,
stencil, custom render targets, point and spot lights, device reset and
context recovery remain unsupported. The managed adapter retains event handlers
for collection but has no reset path yet. Active D3DM sessions reject checkpoint
capture before serialization.

Run `cargo test --locked -p pocket-d3dm` for synthetic rendering checks.
For the optional animation tests, set `POCKETHLE_MATRICES_EXE`,
`POCKETHLE_TEXTURE_EXE`, `POCKETHLE_LIGHTS_EXE` and `POCKETHLE_MESHES_EXE` to the corresponding original
managed samples and run
`cargo test --locked -p pocket-netcf managed_d3dm -- --ignored --test-threads=1`.
Set `POCKETHLE_NETCF_TEST_GPU=1` to require the native graphics backend.

For the animated room, set `POCKETHLE_LIGHTING_EXE` and run
`cargo test --locked -p pocket-netcf animated_lighting_uses -- --ignored`.
The test checks wall and floor colors across two light selection cycles,
live object counts and device release. The same GPU switch applies.

For procedural terrain, set `POCKETHLE_FRACTAL_EXE` and run
`cargo test --locked -p pocket-netcf indexed_terrain -- --ignored`.
The test checks replacement of the height array on click, frame changes,
live object counts and shutdown. It uses the same GPU switch.

For the forest scene, set `POCKETHLE_BILLBOARD_EXE` and run
`cargo test --locked -p pocket-netcf sorted_billboards -- --ignored`.
The test checks the order of all 75 trees against the camera direction,
frame changes, live object counts and shutdown. The same GPU switch applies.

For formatted text, set `POCKETHLE_TEXT3D_EXE` and run
`cargo test --locked -p pocket-netcf formatted_text -- --ignored`.
The test checks repeated presentation of a static image, paragraph wrapping,
six sprite lines and resource release in portrait and landscape. The same
GPU switch applies. At 320 × 240 the sample positions the red line and the
first white line at the same height. Use 240 × 320 to see them separately.

For the sensor-driven model, set `POCKETHLE_VIEWER_EXE` and run
`cargo test --locked -p pocket-netcf sensor_viewer -- --ignored`.
The test varies gravity, restores the initial pose, zooms in and out at
constant tilt, and closes with Escape. The same GPU switch applies.
The default upright sensor position gives a close overhead view.
A flat device with positive Z acceleration gives a frontal view.

For standalone streams and a guest-driven render loop, set
`POCKETHLE_DRIVING_EXE` to the original executable with its adjacent
`data` directory and run
`cargo test --locked -p pocket-netcf driving_session -- --ignored`.
The test checks the 480 × 640 back buffer, scaled score display,
steering in both directions, object collection and shutdown.
The same GPU switch applies.

For adapter diagnostics, set `POCKETHLE_DOCTOR_EXE` to the managed utility and
run `cargo test --locked -p pocket-netcf adapter_diagnostics -- --ignored`.
The test selects the adapter, expands the mode and capability groups, scrolls,
repeats detection, moves the splitter and closes in both orientations.
This path uses Forms without creating a graphics device.

To check the guest loader separately, set `POCKETHLE_MESHES_EXE` to the original
sample and run `cargo test --locked -p pocket-netcf embedded_mesh_loader -- --ignored`.
This compares the vertex and index buffers with the embedded resource and checks
the material, texture name and attribute range. It does not test rendering.

## Renderer identity

For GLES 1.x, guest `glGetString(GL_RENDERER)` returns the active host OpenGL
renderer name when a native renderer exists, or `PocketHLE Software Rasterizer`
in PocketHLE-Reborn's software mode. The host name is captured once during renderer initialization
and follows the current EGL surface's renderer; querying it does not bind a
context or synchronize GPU work. Guest strings retain the existing process-owned
allocation cache, so earlier returned pointers survive a backend change.

This identifies the host OpenGL implementation, including ANGLE or a host
software renderer such as llvmpipe when present; it is not a host GPU inventory.
Guest `GL_VENDOR`, `GL_VERSION` and extensions still describe PocketHLE-Reborn's emulated
API. The shared implementation applies to desktop and Android. Games which
branch on renderer-name substrings can consequently select different paths.

The GLES 2.0 guest renderer string is `Adreno 200 (PocketHLE)`. The
**Generic OpenGL ES (2.0, Common)** settings label identifies the profile.
The guest renderer string identifies the compatibility target, independently
of whether host OpenGL runs on a GPU or through a software driver.

## Authority and lifetimes

- Preserve CPU/GPU authority epochs, immutable snapshots, leases and ready/done
  fences. Never overwrite a leased texture or display a stale image after a
  newer CPU mutation.
- Desktop uses a latest-image mailbox rather than an accumulating frame FIFO.
  Superseded images release outside its lock. The native pool is bounded to five
  slots; bounded queueing and bounded resource storage are separate requirements.
- ARM identity virtual-TLB mapped GAPI can retain a deferred data provider.
  Real data reads and partial writes materialize; TLB maintenance FETCH requests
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
Reclaim both after the last selection; preserve stock and borrowed DirectDraw
ownership. Pending deletions are saved in GDI field version 2.

## Shell popup composition

Command-bar dropdowns and TrackPopupMenu popups are drawn onto the same temporary
CPU presentation copy used by the SIP overlay. Ordinary command bars retain
their window composite, but popup pixels never enter the guest GDI/GAPI buffer.
Closing a popup therefore reveals the existing game image even when the guest
has no new paint pending (Springer's static title screen exercises this case).
`KernelState::presentation_menu_handle` is the shared visibility decision used
by Desktop and Android to suspend shared-texture handoff while a popup is shown.
Ordinary text popups need no retained backing copy. Native owner-drawn menus
use bounded memory DCs and bitmaps for `WM_MEASUREITEM` / `WM_DRAWITEM`; the guest's
item data remains borrowed. Their measurements and pending callbacks are carried
by the independent `menu_drawing` snapshot record. Closing a menu or retiring its
GUI thread releases these presentation resources.

## PocketPC graphics compatibility options

PocketPC games with detected OpenGL ES expose **GPU compatibility profile** in **Graphics**
settings on desktop and Android. The global **GPU rendering** option selects the
GLES 1.x backend for all games. Older per-game `gpu_renderer` values are ignored
on load and removed when the game settings are saved.

| Profile | Compatibility behavior |
| --- | --- |
| Generic OpenGL ES (1.1, Common) | Standard behavior; no Intel bias or NVIDIA combiners. This is the default. |
| NVIDIA GoForce 5500 (OpenGL ES 1.1, Common) | Allows detected clients to use AR10/AR11 combiners, exposes legacy OES VBO entry points and an RGBA8 pbuffer configuration without depth; standard depth bias. |
| Intel 2700G (OpenGL ES 1.0, Common-Lite) | Enables the Intel depth-bias model and opaque coplanar tolerance; NVIDIA combiners disabled. |
| Generic OpenGL ES (2.0, Common) | Selects the programmable guest EGL and GLES path for `libEGL.dll` and `libGLESv2.dll`. |

The persisted per-game `gpu_compatibility_profile` enum replaces both global
compatibility booleans. Old global values are ignored, not inherited; existing
entries without the field use Generic. The GLES 1.x profiles apply in software
and GPU modes. The GLES 2.0 profile uses the native host graphics driver.
Profile changes take effect on the next launch. Gizmondo uses its own driver and combiner policy.
The profile labels identify guest compatibility targets. The host driver still
determines the actual rendering device.

The [Compatibility dialog](FRONTENDS.md#pocket-pc-compatibility) offers a
GPU profile selector only when the executable's OpenGL ES profile is ambiguous.

A direct `libGLESv2.dll` import, or the existing runtime-link signature
using `libGLESv2.dll` and `glCreateShader`, selects **Generic OpenGL ES (2.0,
Common)** on a fresh import. A direct `libGLES_CL.dll` import selects
**Intel 2700G** when GLES 2.0 was not detected. A reference to
`libGLES_CM.dll` leaves the GPU profile ambiguous on Pocket PC. Users can
change the profile later under **Graphics**. Reimporting an installed game
preserves its saved profile. NVIDIA selection enables the existing
extension and program detection paths.

### Generic OpenGL ES 2.0 programmable rendering

The profile provides a GLES 2.0 implementation with its own EGL
context, programmable state and object namespaces. The window configuration
advertises RGB565 color, 16 depth bits and 8 stencil bits. The native window
framebuffer uses an RGBA color texture and a packed `DEPTH24_STENCIL8`
attachment. `eglGetConfigAttrib(EGL_DEPTH_SIZE)` reports the virtual EGL
configuration's 16-bit depth. `glGetIntegerv(GL_DEPTH_BITS)` queries the currently
bound native framebuffer, so it can report 24 for the default attachment or
a different depth for an application-created framebuffer. Host GLES compiles
the guest GLSL ES source. The desktop GL path adapts supported shader sources
for GLSL 1.20.

- **Dispatch.** An owned offscreen context can use a single native context
  identity check when it is already current. A context change uses the full
  EGL/WGL binding path. The renderer skips redundant buffer bindings, active
  texture selections and vertex-attribute enable changes after validating
  their arguments.
- **Presentation.** Window swaps publish an immutable texture from the same
  bounded pool and fence protocol as the GLES 1.x renderer. The GUI can consume
  the texture within the shared context group without reading pixels to RAM.
  The current export copies the window framebuffer into a leased GPU texture.
  A CPU readback remains available when shared export is unavailable. An
  explicit guest `glReadPixels` reads the currently bound framebuffer into
  guest memory and respects pack alignment, including padding between rows.
- **Textures.** The renderer submits compressed ATC blocks directly when the
  host driver reports support for the requested format. The CPU decoder
  provides RGBA uploads for unsupported ATC formats. In that case the
  renderer releases the compressed input after decoding, before the upload.
  When a native ES upload succeeds, its level metadata takes ownership of
  the original compressed blocks without an extra copy.
- **Geometry.** Guest buffer objects use native GPU storage. Client vertex and
  index arrays are read from guest RAM into reusable native buffers. The
  renderer skips identical uploads and updates the contiguous span covering
  changed bytes. It uses a CPU copy of element data when it needs to bound a
  client vertex array. Guest textures and buffer contents stay in native
  storage until updated or deleted. The application can reuse them across
  draws and swaps.

`glVertexAttribPointer` reads its six arguments with one register batch and one
eight-byte stack read on Unicorn. The CPU fallback preserves ARM and MIPS O32
argument placement, and object-name remapping still runs on the resulting values.
This reduces argument-fetch overhead in workloads such as Electopia without
caching guest arguments or skipping native attribute declarations. Memory faults,
render state and snapshot payloads retain their existing ownership boundaries.

For Electopia, select **Generic OpenGL ES (2.0, Common)** and
**800×480 (WVGA landscape)**. The CLI accepts both `--gles2` and the
existing `--adreno200` flag.

```sh
pockethle run ElectopiaSetup.cab --gles2 --screen 800x480
```

The profile dispatches all 142 core GLES 2.0 entry points.
Framebuffer-to-texture copies use native OpenGL calls without reading back
pixels. Compressed subimage uploads use host-supported formats. The profile
advertises zero shader binary formats.

Electopia reached its menu and attract mode under Linux Mesa llvmpipe.
GLBenchmark 2.0.3 reached the test menu and rendered Egypt. GLBenchmark
enumerates and queries EGL configurations and the window surface before
running GLES2 tests.
After **More → Run the test**, the default selection can leave a black image
visible while the benchmark loads resources and draws without swapping. The
**Swapbuffers** test provides a short presentation check.

Shared presentation tests verify deferred CPU access and retained texture
contents. [Local timing and validation records](history/VALIDATION.md#electopia-and-glbenchmark-optimization-validation)
describe the measured sequences. Physical GPU timing on Windows, Steam Deck
and Android remains pending for these comparisons.

### EGL window recreation

A deleted surface may retain backing while still current, but only live surfaces
reserve their native window during `eglCreateWindowSurface`. The Gizmondo kiosk
MultiBoot launcher destroys its current context/surface, terminates EGL, launches
a child and initializes EGL again on return without an intermediate unbind.
The replacement surface must receive a fresh handle. Keep the old backing until
the successful context switch collects it; do not resurrect deleted objects or
reset the whole parent renderer. Normal duplicate-window rejection, and the
GoForce profile's acceptance of a repeated live window, remain in place.
This EGL lifetime fix is shared by desktop/Android and software/GPU rendering.

### Intel 2700G depth-bias model

**Intel 2700G depth-bias compatibility** retains the reference driver's integer
encoding: ignore the slope factor, arithmetic-shift the signed 16.16 units,
and clamp the signed magnitude. The constant offset is modeled in the 16.16
primitive-input domain, independently of the advertised 24-bit depth storage.
This is an inferred hardware model, based on the driver's fixed-point vertex
and command path, rather than a claim of bit-exact 2700G rasterization. It
restores the continuous projected headlight pass in GeoRally EX without a
title check, binary patch or disabled depth testing.

Software applies that normalized constant directly. Native GL/GLES measures
the host polygon-offset step once per renderer/depth format on the first
nonzero Intel-biased draw or eligible tolerance replay, using a temporary 2x2
target. The measured step is cached; explicit guest polygon offsets use native
polygon offset without readbacks, shader depth writes or additional rendering
passes. The setup preserves the live
surface, clears its temporary resources and invalidates only the affected
host state caches. It does not run for an inactive profile or a draw needing
neither nonzero offset nor tolerance.

The stronger constant offset can change shadows or decals in other applications
using this profile. Foreground occlusion remains enabled. The ordinary GLES
offset policy, guest depth-bit queries, render scaling, presentation, screenshots
and recordings retain their existing paths. Shared code serves desktop and
Android; native GL/GLES tests cover both depth formats and 1x/2x rendering.

### Intel 2700G opaque coplanar tolerance

The same existing Intel profile also permits a bounded color-only replay for
nearly coplanar opaque triangles. This is an **empirical compatibility
approximation**, not a measured MBX register value or exact GLES depth semantics.
THPS2's fixed-point projected decals cross their backing ramp's submitted depth
as the camera moves, with reversed `GEQUAL` testing and no polygon offset. A
normal draw preserves the nearest real depth; a second draw may contribute color
within `16 / 65536` of that depth, towards the camera. It never writes depth,
so the tolerance does not accumulate across draws. The sign is reversed for
`LEQUAL` versus `GEQUAL`. There is no game, executable or texture identification.

Eligibility requires enabled depth testing and writes, the default depth range,
`LEQUAL` or `GEQUAL`, no explicit polygon offset, no logic operation and at least
one writable color channel. Blending must be disabled or standard
`SRC_ALPHA, ONE_MINUS_SRC_ALPHA`. The replay accepts only fully opaque fragments
and only when the original alpha test also accepts them; translucent fragments
therefore retain their original single-pass behavior. Points, lines, strict
`LESS`/`GREATER` tests, additive/multiplicative effects and NV combiners keep their
existing paths. The explicit GeoRally EX depth-bias model above is unchanged.

Software reuses transformed vertices and the existing constant-offset rasterizer.
Native GL/GLES reuses buffers, textures and the current general/affine shader,
temporarily setting alpha rejection, depth-write mask and calibrated polygon
offset, then restoring host state. Alpha-test-free fast shader variants are not
used for these draws. There is no per-draw readback, new texture upload, shader
depth write or format/presentation change. Both backends, render scaling and the
shared desktop/Android implementation use the same rule.

Eligible triangles are rasterized twice: this has a real GPU cost, or CPU cost
in software mode. Nearby hidden opaque surfaces within the tolerance can become
visible or change overlap order in other Intel-profile games. Generic and NVIDIA
profiles do not enable this Intel approximation. The previously referenced
`proof/thps2-hangar` capture is not present in this repository. No reproducible
before/after image or timing claim is established by that missing record;
validate the approximation on the target workload when changing it.

## Native fixed-point vertex attributes

Advertising `GL_FIXED` fetch does not guarantee that the host preserves exact
16.16 coordinates. During renderer creation, supported hosts undergo one small
private framebuffer check against the existing float conversion. It covers
positive, negative, fractional and extreme values, plus implicit components of
two-, three- and four-component arrays. Float equality and deliberate inequality
are controls; failure or an inconclusive check disables native fixed fetch for
that renderer. There is no driver-name or application-name selection.

The existing stream builder then converts fixed components to `GL_FLOAT` before
upload, preserving capture, VBO bindings, strides and index semantics. Other
native attribute types remain eligible. Transforms, lighting and rasterization
still run on the host GPU. The check is shared by desktop and Android and does
not change the Intel depth-bias model or Gizmondo driver rules.

This addresses PowerVR SDK Vase/Trilinear backgrounds on hosts where fixed `1.0`
arrives above `1.0` and is clipped. It does not move clip planes, add coordinate
epsilons or modify guest binaries. Validation uses a temporary 8x3 RGBA target,
at most three tiny readbacks, and releases its resources before guest rendering.
The result is stored per renderer; no validation or readback occurs per draw.
Hosts that pass retain native fetch. Failed hosts pay CPU conversion costs for
fixed streams, with four bytes per component before and after conversion.

## PVRTC texture capability

Both renderers expose `GL_IMG_texture_compression_pvrtc` alongside its four
PVRTC1 RGB/RGBA 2bpp/4bpp formats in `GL_COMPRESSED_TEXTURE_FORMATS`. Full
uploads, explicit small mip levels and whole-level compressed replacement use
the shared texture validation/decoding path. Partial PVRTC rectangles remain
invalid, as required by the extension. A host without native PVRTC support uses
the existing decoder and uploads RGBA texels; host extension support does not
control the guest capability.

Clients such as DoomGLES 2700G check the extension string before loading their
compressed assets. Listing the formats without the extension leaves those
textures unloaded. Advertising this implemented capability is shared across
platforms and does not require a device profile or game-specific detection.

## EGL surfaces and shared objects

The generic Pocket PC Auto catalog includes configuration 1 (RGB565) and
configuration 2 (RGBA8888).
Both support windows and pbuffers; only RGB565 supports native GDI pixmaps.
An application may request WINDOW_BIT|PBUFFER_BIT with alpha=8 while creating
only an offscreen image. Removing RGBA8 window capability prevents such clients
from selecting their alpha passes (as observed in DoomGLES).

`eglChooseConfig` filters first, then sorts before truncating the output. EGL 1.1
prefers more bits in explicitly requested nonzero color components, then a
smaller total buffer size and configuration ID (other criteria are equal here).
Omitted, zero and DONT_CARE components do not affect that color preference.
Queries, configuration IDs and readback describe the actual attachments.
Incompatible context/surface pairs return EGL_BAD_MATCH.

The per-game **Graphics → OpenGL ES surface format** setting is available
for PocketPC games with detected OpenGL ES on Desktop and Android. **Auto** uses the selected driver
profile's default catalog and ordering. **RGB565 only** limits EGL to configuration 1. **RGBA8888
only** offers the RGBA configurations supported by the current profile. A
forced format can leave some requests without a compatible configuration.
Existing Pocket PC **RGBA8888 only** choices migrate to the new setting.

The format is fixed before the first eglInitialize and remains fixed across
termination and reinitialization. Suspended parent sessions retain their own
choice, and games launched by the same compilation inherit its settings.
The setting affects the OpenGL ES 1.x EGL catalog in software and GPU modes.
Direct GAPI/GX/GDI memory and OpenGL ES 2.0 are independent of this setting.

On Intel 2700G, **Auto** advertises RGB565, the native color format of the
emulated Pocket PC display. The original driver derives its configurations
from the native display format. PocketHLE models the RGB565 configuration
without adding the original multisample variants. The manual Pocket PC
format choices still apply to this profile.

The Gizmondo GoForce 4500 driver exposes RGB565 color only, independently of
Pocket PC settings. PocketHLE keeps its existing RGB565 depth configuration.
Stuntcar Extreme in Fathammer Classics uses RGBA readback to build its HUD
textures. On RGB565, readback reports alpha 255 and preserves the blue color
key used to make the text background transparent.

EGL share groups own named textures, buffers and NV program bodies. Bindings,
constants, enables and texture object zero are local to each context. Bound
objects survive name deletion while another context retains them. Namespace
ownership moves only at context switches; draws do not acquire a shared lock.

Surface renderers retain native texture uploads for live nonzero object
identities within the same group. Existing image-revision and mip/filter checks
still update changed images. On a shared-context switch, prune unlinked objects
and invalidate the surface's cached object zero. Crossing unrelated groups or
an implicit/no-context boundary clears those surface caches: equal numeric IDs
and revisions must never alias across namespaces. Cache maintenance runs with
the owning native context current and is distinct from guest glDeleteTextures(0),
which remains ignored. Useful images stay resident longer, increasing possible
VRAM use; orphan/group/renderer cleanup remains required. Immutable snapshots,
reader fences and GPU/CPU pixel authority are separate contracts and unchanged.

## NV combiner execution

The CPU decodes supported AR10/AR11 programs at load; native GPU execution uses
cached host shaders, while software rendering evaluates the supported arithmetic
on the CPU. New programs must fail explicitly when unsupported rather than
substitute a guessed shader or select a game-specific path.

Fetches can select x/y independently: selector banks 0..7 and 8..15 identify x
and y. Storage tracks six coordinate sets; capacity checks reject unavailable
sets. AR10 retains its own four-coordinate/two-temporary encoding limits;
AR11 supports its additional registers and signed quarter-unit immediate
literals. Supported equality/inequality rejection discards a fragment without
writing color or depth. The 5500 profile also supports AR11 color-register
routing from interpolated coordinate components and co-issued RGB reads of
texture alpha initialized by the alpha calculation without a texture fetch.
Coordinate-only inputs do not enable samplers, and active unsupported color
selectors still reject the program. This is not complete or bit-exact GoForce
conformance.

Five/six-coordinate GPU programs use separate shader variants and attributes
8/9, preserving normal/fog/provoking/point locations, ordinary four-coordinate
packing and compact deduplication keys. Wider programs need at least ten vertex
attributes, ten varying vectors and seven fragment texture units on the host;
program loading checks that capacity. Software has six-coordinate storage too.
Expanded CPU vertex records carry two additional coordinate sets; preserve the
compact upload path when those coordinates are unnecessary.

A program's conservative sampled-texture mask controls native sampler
preparation. Coordinate-only stages still supply transformed/projective vertex
coordinates, but their texture objects and LOD limits cannot trigger uploads,
bindings or an unnecessary range shader. Referenced high samplers still need
the established white fallback when their image is incomplete and absent from
enabled stages. Fixed-function rendering prepares/rebinds its units normally.
Inactive host vector/matrix uniform locations return before payload/cache work;
active uniforms retain their per-program value cache. These rules preserve
NV/fixed-function transitions rather than changing guest texture state.

Framebuffer reads use a conservative channel-dependency mask computed at load.
When a draw cannot write a sampled channel, the native renderer batches it and
reuses its destination copy while those channels are valid. Each draw
invalidates the channels it can write. Color clears, surface reallocation,
native pixmap uploads and checkpoint restores invalidate the whole copy.
RGB565 has no writable alpha channel. True read/write hazards and logic
operations still capture the destination per primitive, preserving depth,
blending and color masks.

## Internal resolution

Internal rasterization resolution, guest logical resolution and display zoom are
three different quantities. In **Emulator Options**, host OpenGL for GLES 1.x and GLES 2.0
offers **Native**, **2×**, **3×** and **4×**. By default, a multiplier
applies only to 320×240 and 240×320 surfaces. Check **Apply to all resolutions,
including sizes other than 320×240** to apply the same multiplier to all
supported surface sizes. The checkbox is disabled at **Native**. A surface
stays at its native size if enlargement would exceed the renderer's
dimension limit. GLES 2.0 uses the multiplier on its EGL window framebuffer.
Offscreen guest framebuffers retain their allocated sizes. The scaled window
frame is presented at render resolution, and guest read/copy calls resolve
to the logical size on the GPU. Hosts without scaled framebuffer blits use
native window resolution. Changes apply the next time a game launches.

| Serialized value | Multiplier | Surface sizes |
| --- | --- | --- |
| 1 | Native | All |
| 2 | 2× | All |
| 3 | 2× | 320×240 and 240×320 |
| 4 | 3× | 320×240 and 240×320 |
| 5 | 4× | 320×240 and 240×320 |
| 6 | 3× | All |
| 7 | 4× | All |

The serialized values preserve existing settings.
Evaluate the policy on surface creation/resize, including parked/restored
surfaces. Viewport/scissor and point/line density follow the effective scale.
Queries, input coordinates and guest read/copy buffers stay logical-sized.
Present the produced high-density image directly; do not downscale to QVGA and
then upscale it again. Real CPU overlays use the appropriate native composite.

Software GLES, GDI, DirectDraw and direct GAPI do not gain internal geometry
detail from this option. Source textures and low-resolution text/sprites retain
their original detail. Multipliers increase pixel count quadratically and may
increase GPU, memory or logical-resolve cost.

## Display size and filters

The frontend fits the produced image and maps input through the same rectangle.
Its [geometry rules](FRONTENDS.md#image-geometry-and-input) define the viewport
limits and integer fitting grid. For non-GLES Gizmondo images, the internal
resolution setting also supplies a host-only presentation density floor. A native
320×240 texture can fit as a 640×480, 960×720 or 1280×960 image while the texture
bytes, guest coordinates and capture source retain their existing dimensions.
The filter samples the original texture; the density floor needs no CPU resize.

The [per-application filter](OPTIONS.md#presentation-filter) runs after rendering
at native or scaled resolutions. No filter uses the ordinary presentation path,
including display fitting. xBRZ preprocesses pixels on the CPU and can lower the
presentation rate. Changing filters invalidates the upload, including xBRZ
output dimensions. SMAA runs while selected and reuses the active GL context.

Desktop and Android use the same [reconstruction shaders](../frontends/shared-assets/shaders)
and [SMAA shaders, lookup textures and license](../frontends/shared-assets/shaders/smaa).
Edit the shared files only. Desktop embeds them at compile time and uses one
[program builder](../frontends/pocket-desktop/src/display_program.rs) for reconstruction,
shared display conversion and SMAA. Android keeps the same runtime paths under
`assets/shaders/` and `assets/shaders/smaa/`. The APK check compares each entry
with its source and rejects duplicates.

## FPS and frame limits

**Show FPS** measures image identities drawn by the frontend. **Show IPS**
measures changes to the logical RGB565 image. GX compares completed images
using the existing readback. On desktop and Android, an unchanged GX present
still follows the display clock but does not count as a new image. A change
to a guest overlay can still produce a new image. EGL measures completed window swaps, and GDI
measures published images after drawing operations have been grouped.
With both options enabled, the badge combines these measurements and updates
once per second at the top right. Both rates are independent of physical scanout.

EGL uses its CPU pixel presentation path while measuring IPS, including when
shared textures would otherwise be available. This can affect performance.

**Show CPU/GPU/RAM usage** updates once per second inside the top-left corner
of the displayed image. Its worker runs independently of frame presentation
and requires no pixel readback. CPU is PocketHLE process time divided by
elapsed time and available logical processors. One fully occupied core on
a four-core device reads about 25%. GPU is system-wide and includes other
applications. Windows reports the busiest GPU engine across processes.
Linux uses the highest available DRM `gpu_busy_percent`. Android reads
accessible KGSL, DRM or GPU devfreq counters without additional permissions.
RAM shows the current resident memory of the PocketHLE process in MiB,
including shared pages. It uses the working set on Windows and `VmRSS` on
Linux and Android. This value can differ from private memory and includes
host allocations beyond the emulated RAM.
A missing or restricted counter displays **N/A**. The counters stay outside
guest memory, recordings and snapshots.

The [frame limit and VSync settings](OPTIONS.md#emulator-options)
control distinct clocks. Explicit EGL, GX and DirectDraw presentations follow
the selected limit, including 120 fps and Unlimited. Without an explicit
presentation boundary, Unlimited still coalesces intermediate dirty GDI updates
at 60 Hz. Guest vertical-blank waits use the modeled display clock.

### GDI frame pacing

Desktop and Android share the same GDI limiter. The per-game frame rate
overrides the global setting. A positive limit also paces a game that keeps
a device context open and replaces the whole screen or visible window client
with a bitmap. This applies to source copies through `BitBlt`, `StretchBlt`,
`SetDIBitsToDevice` and `StretchDIBits`. A copy may extend beyond the canvas.
The emulator waits before drawing, using the existing display deadline and
cooperative scheduler. A retry rechecks the target before touching pixels.

GDI has no universal frame marker. Each qualifying full copy outside a paint
transaction counts as a pacing opportunity. A game doing several such copies
per update may run slower than the selected rate. Partial and clipped draws,
offscreen bitmaps and screen readbacks do not trigger this wait. A loop made
only of partial updates outside paint transactions can still advance faster
than its displayed images.

A positive game limit also paces changed native window painting at the paired
BeginPaint/EndPaint boundary. Drawing operations within that transaction are
not individually paced. Empty, hidden/offscreen and unrelated memory-only
paints do not wait, and an actual GX/EGL/DirectDraw presentation within the
transaction already pays the limit. Unlimited and the absence of a selected
cap keep their previous behavior. Native paint updates remain IPS telemetry;
this boundary does not manufacture completed game-frame counts. V-Rally's
self-invalidating paint loop advances its panorama once per update, so merely
coalescing its display while allowing hundreds of guest paints per second
does not control that animation. See the
[measured investigation](testing/VRALLY-2026-11-20.md).

### DirectDraw timing and primary frames

`WaitForVerticalBlank` uses a modeled 60 Hz monotonic clock. BEGIN waits for
the next edge and END for its end. Preserve deadlines and arguments across
retry, yielding the main thread to runnable workers and parking a waiting
worker. Keep the API gate free and skip missed deadlines after a slow slice
or parent resumption.

Pace full-primary writable Lock/Unlock and synchronized Flip, even for
unchanged pixels. A vertical wait pays once for the next presentation; preserve
`DDFLIP_NOVSYNC`. Partial, read-only and off-screen updates do not pay a display
wait. COM views share the pixel lock. Suppress partial primary publication
during scanline copies and readback, publish at Unlock and preserve unlocked
GAPI/direct writes. Track image revisions and completed presentations separately.
[DirectDraw validation](history/VALIDATION.md#directdraw-refresh-and-complete-presentations) ·
[Input delivery](FRONTENDS.md#guest-input-delivery)

## DirectDraw surface interfaces

A shared CE Surface5 IID identifies both SDK families. QueryInterface from a
retained Surface4 starts an ambiguous view with compact slots. A slot-19 Lock
selects compact; a writable 124-byte descriptor at slot 25 selects retained
(Lock 25, Unlock 32, AlphaBlt 45). Views share pixels and own separate vtables.
A 124-byte descriptor uses 0x200 for PRIMARYSURFACE and 0x40 for OFFSCREENPLAIN;
the compact 108-byte form uses 0x40 for primary. Keep creation and returned
capabilities consistent. A HWND and cooperative flags at DirectDraw slot 20
identify the legacy SetCooperativeLevel form.

Classic Compendium leaves Lock output uninitialized. NULL RECT/event plus
WRITEONLY and a writable 124-byte result identify the retained form even with
dirty dwSize. Once selected, use DDSURFACEDESC2 and leave the byte after it
untouched. At slot 7, retained BltFast takes a known source surface in r3,
bounded coordinates and BltFast flags; compact uses Flip. Copy the source
rectangle and publish the primary result. Confirm the guest reaches language
selection and responds to input.
[FIFA startup evidence](history/VALIDATION.md#directdraw-startup-and-compact-versus-retained-dispatch)

## Input-induced desktop stutter

In Desktop Run mode, native frame-ready notifications feed a coalescing mailbox.
The UI follows arriving images and requests a fallback repaint after 100 ms of
inactivity. Eframe suspends automatic input-follow-up repaints for this update
and keeps explicit UI requests. Controller events retain analog values and button
transitions. Wheel and touch-move redraws can wait for the next image, while touch
start, end and cancel still wake immediately. See the [original investigation](history/GRAPHICS-EVIDENCE.md#desktop-input-stutter).

## Validation and compatibility boundaries

HARDWARE DIAG samples costly paths; it is not exhaustive OpenGL ES conformance.
Compare software/GPU geometry, lighting, alpha, textures/mips, HUD, offscreen
surfaces, read/copy operations, child/parent return, rotation and captures.
Khronos API names being registered does not alone prove complete semantics.
Compatibility also includes the observed Gizmondo GoForce driver behavior;
do not silently substitute a vendor quirk for the general API contract.

Use the same binary, scene, settings, resolution, device power state and driver
for before/after comparisons. Report CPU submissions, GPU rendering and displayed
images separately. Do not infer a platform-wide speedup from a synthetic test.
The archived maximum-mip, texture validation, alpha/depth-clear and compressed-
texture notes retain narrower reproduction details and their limits.

## Recognizing a fixed-size software renderer

GAPI imports alone neither prove resolution independence nor exclude dynamically
loaded GLES. Follow reported width/height and signed byte pitches into allocation,
row addressing, clipping, depth and projection. Hardcoded 320x240 or a 640-byte
RGB565 row is evidence of an assumption, not sufficient proof by itself. A game
may query the display but still render to a fixed private buffer. Increasing the
reported framebuffer size alone cannot safely add internal rendering detail.

## Android shared GLES presentation

GPU-enabled Android sessions create an independently retained EGL root before
starting any emulator process. Each replaceable GLSurfaceView context and each
native GLES renderer shares that root. The root is destroyed only after all
session/child jobs have joined. Native root metadata closes before Java destroys
the root. Android's existing process-wide display initialization lease also covers
borrowed contexts; the framework can release its own initialization without
invalidating the native renderers. This relies on Android EGL's reference-counted
initialization, not a portable EGL refcount assumption.

A valid shared window publication is taken before the frame hook performs any
CPU black scan, image-change scan or composition. The frontend transfers a
28-byte geometry/token descriptor, not image pixels or a persistent GL name.
Bounded latest/presented mailboxes retain immutable leases. A synchronous JNI
callback samples the texture inside the existing SharedFrame consumer/fence
scope; it does not retain the source name after returning.

The UI performs the established RGB565/row-order/backlight conversion into its
own texture on the GPU, using the same SHARED_DISPLAY_FRAGMENT as desktop, then
applies its existing filters/rotation/display geometry. GPU-created images retain
their physical density and logical guest size. CPU presentation remains for
software rendering, xBRZ preprocessing, IPS measurement and real CPU/GDI/system
video composition. Real guest reads still materialize pixels coherently.

Surface destruction releases only the consumer guard and context-local objects;
the independent root and last immutable image remain valid for surface recreation.
Shared UI texture/program objects are deleted through the root before the old
consumer context disappears, avoiding accumulation across recreations. If the
optional sharing/conversion transport fails, a forced CPU refresh can republish
the current image even when the guest is idle. It does not increment the guest
publication or completed-presentation counters. GPU renderer failures retain
their existing fatal reporting; this is not a software-renderer recovery scheme.

The log distinguishes `PRESENTATION=GPU_SHARED (Android)` from `CPU_UPLOAD`.
The diagnostic `shared_convert` stage times CPU submission of the GPU conversion;
it is separate from CPU pixel preparation and from asynchronous GPU execution.
No GL finish, CPU fence wait or unconditional readback is added. Snapshot pool
pressure can still select the established CPU path.

The [recorded transport checks](history/GRAPHICS-EVIDENCE.md#android-shared-presentation)
distinguish headless/type checks from APK and physical-device validation. They
are not a device FPS guarantee or proof of recovery from device-wide context loss.

## Android packed CPU-origin images

Logical GAPI/GX/GDI images can keep their native little-endian RGB565 bytes all
the way through JNI. A versioned `-3` header carries logical dimensions and a
frozen backlight value, followed by exactly two bytes per pixel. No guest drawing
is moved to the GPU: the game/HLE still writes CPU memory, and publication/IPS
boundaries are unchanged. The optimization is host presentation preparation.

The ES3 presenter uploads the bits as an R16UI texture and performs exact integer
5/6/5 bit expansion and backlight arithmetic into its ordinary RGBA8 texture.
SMAA/reconstruction/rotation then use their existing path. This avoids relying
on normalized RGB565 sampling's rounding and keeps filtering after brightness,
as on the former CPU-conversion path. Row zero remains the logical top row.

`Framebuffer::presentation_rgb565_unadjusted` exposes only a complete native
logical image with a valid 16-bit byte layout. The existing desktop
presentation_rgb565 method retains its neutral-brightness-only contract.
Alternate/high-density render images keep their previous RGBA transport, without
losing physical resolution. xBRZ explicitly expands packed pixels on the CPU;
an unavailable/failing integer conversion also falls back to CPU expansion.
The GLES shared-texture transport remains separate and unchanged.

The UI logs `format=RGB565 conversion=GPU` for packed uploads, and explicitly
reports RGBA/CPU fallback. The input/output textures and programs follow the
same surface/share-group teardown rules as the shared presenter. Diagnostics
remain default-off; `rgb565_convert` measures CPU submission of this GPU pass.
The new opt-in `shared_snapshot_wall` span covers native shared snapshot export,
so another 1x/2x capture can distinguish export cost from explicit pixel readback.
It is inclusive of host activation/copy/fence submission, not GPU busy time.

The [recorded packed-image checks](history/GRAPHICS-EVIDENCE.md#android-packed-images)
cover headless ES3 color equivalence and protocol tests, not physical-device
performance or a diagnosis of unrelated sparse-frame/thermal stalls.

## Native image-decoder dependencies and zlib streams

A native graphics DLL can fail before making any display calls if one of its
imported dependencies is missing from the runtime HLE classification. `zlib.dll`
is implemented in HLE and must be recognized there too; native import graphs
must not require a separate zlib binary just to reach that implementation. If a
real zlib DLL is supplied, its exports and stream state remain native: HLE/native
inflate handles must not be mixed. The dependency graph and direct static imports
both preserve that provider choice.
Native dependencies remain transactional and real missing libraries/exports
still fail loading. No game-name or DLL-version-specific fallback is added.

Some CE DLLs tagged IMAGE_FILE_MACHINE_THUMB expose an ARM DllMain attach stub.
The entry-mode detector recognizes the two-instruction ARM sequence
`str lr,[sp,#-4]!; cmp r1,#1` for Thumb-tagged images, alongside the existing ARM
prologues. Matching only the header or the first halfword is insufficient.
Genuine Thumb entries and other first-word lookalikes retain Thumb mode.

The guest zlib ABI includes named `crc32` (incremental seed, null/empty buffer
semantics) and `inflateReset` (same stream handle, reset decoder/totals/adler).
The guest streaming decoder uses the checkpointable miniz_oxide core through
an exact-output-boundary adapter. It retains only decoder state and a bounded
sliding window. This differs from the old flate2 miniz wrapper, which could consume
all compressed input while staging rows beyond the caller's output space. Older
native libpng clients that process IDAT only while avail_in is nonzero then
reported "Not enough image data". The small-row regression remains in place;
fragmented headers, long Huffman matches, window rollover and cold continuation
are also tested. General flate2 consumers (imports, backup/snapshot compression
and image codecs) retain the workspace zlib-rs backend. See
[Snapshot internals](SNAPSHOTS.md#live-decompressor-checkpoints) for the saved
state and ABI checks. This is not a universal decoder performance guarantee.

The following reproduction used the supplied native runtime; it is not a
requirement to supply that DLL for the supported [MFC bridge](MFC.md), nor
validation of the HLE MFC path. EverQuest Episode I reproduced the original
black framebuffer with its supplied native MFC runtime while GapiDraw calls returned zero after dependency-load
failure. After these common fixes it reaches the character-slot screen through GAPI;
a scheduled pointer tap opens class selection/name entry. Further gameplay and
device-specific behavior require separate validation.
No game executable, image asset or registration check is modified.

## GDI system colors and nearest-color queries

`SetSysColors` validates the index and COLORREF arrays before applying a batch.
`GetSysColor` and `GetSysColorBrush` share the process's stock brushes. Changes
preserve handles and update both selected and saved DCs. The message queue
delivers `WM_SYSCOLORCHANGE` to top-level windows and schedules repainting.
Colors persist in the GDI snapshot and remain local to the guest process.


`GetNearestPaletteIndex` (COREDLL ordinal 948) searches the supplied logical
palette using squared RGB distance. It returns the first closest index,
including zero, or `CLR_INVALID` for an invalid palette handle. It reads
the current entries directly, so `SetPaletteEntries` takes effect immediately.
The lookup requires no DC, RGB565 conversion or framebuffer access.

`GetNearestColor` is a read-only query of the requested DC. PALETTEINDEX resolves
through its selected logical palette (the stock palette by default); RGB and
PALETTERGB resolve directly on the current non-palettized RGB565 device. The
result is an ordinary COLORREF with the renderer's RGB565 bit expansion, not a
palette index or an unconditional zero. Invalid DCs or unresolved palette entries
return CLR_INVALID. No drawing, pixel readback or frame publication is required.
The shared handler applies to desktop and Android and the existing ordinal 952
mapping. This does not add a hardware palette or change the drawing APIs' color
resolution. Other surface formats/palette realization remain separate contracts.

A synthetic regression covers stock/custom per-DC palettes, direct/PALETTERGB
colors, quantization, invalid handles/indices and unchanged publication count.
A missing query can affect a caller's color conversion or transparency setup,
but implementing it alone is not evidence that a reported gameplay artifact is
fixed; compare the same scene before and after.

## GAPI drawing threads and retained-pointer publication

`GXSuspend` keeps the mapped display and pauses frame publication, including
retained-pointer updates. During suspension `GXBeginDraw` returns NULL and
`GXEndDraw` returns zero. `GXResume` allows drawing and publication again.

`AllKeys(TRUE)` routes guest keyboard input to the foreground application
before registered hotkeys. `AllKeys(FALSE)` releases this request.
`GXOpenInput` independently requests capture until `GXCloseInput` and releases
it temporarily during GAPI suspension. Host shortcuts remain under frontend
control. Snapshots retain these flags. Older snapshots default to active
drawing with no key capture.


GXBeginDraw records the acquiring thread. A message-pump poll or nonzero Sleep may
publish a retained display pointer only on the thread that acquired that active
draw, including a worker retaining its pointer. A main-thread yield does not complete another thread's drawing;
GXEndDraw still publishes the finished image. CPU-slice polling remains suppressed
while a draw is active, and the existing main-owned retained-pointer path remains
available, including a transition from explicit EndDraw frames to retained access.
This is thread ownership, not a game-specific wait or a change to GAPI pitches,
colors, frame pacing, input polling or GPU authority.

EverQuest's native graphics path reproduces intermediate menu frames with
silhouettes missing when main-thread message polling publishes a worker's draw.
The issue remains with GetNearestColor implemented. A synthetic worker-draw/main-
poll regression and the existing retained-GAPI tests cover the ownership guard.
Device-specific presentation and later gameplay still need separate validation.

## Native window repaint and GAPI presentation

The GDI compositor uses the top-level USER window order for native window
backings. Activating an older window brings its painted backing and native
children above ordinary siblings while preserving the topmost group.
When an opaque native window fully covers a sibling, the lower window's
invalidated region remains pending until it is exposed.
`ShowWindow` invalidates newly shown windows. A repeated show of an already
visible window does not generate another paint from inside its paint handler.

A dispatched WM_PAINT is a native window redraw, not an additional game-frame
boundary. GXEndDraw in that callback publishes real guest pixels through the
same readback path as other GAPI writes, without a second LCD wait or completed
frame count. The message ID is captured by DispatchMessage and survives scheduler
waits and snapshots; it is not inferred from a game's PC, executable name or a
mutable guest MSG buffer. A nested dispatched timer uses its own message ID and
keeps normal presentation pacing. Ordinary GXEndDraw calls, including unchanged
frames, retain their existing pacing, so timer-driven games do not speed up.

## Paired color capture (desktop diagnostics)

Set `POCKETHLE_COLOR_CAPTURE` to an output directory before launching PocketHLE-Reborn.
At a completed onscreen EGL swap, an enabled session checks once per second for
`capture.request` in that directory. Creating the empty file requests one pair;
the emulator consumes the file. Recreate it to capture again. Offscreen swaps
and cooperative pacing retries do not consume requests. When the variable is
unset, there is no file polling, image allocation or additional GPU readback.
The disabled path retains only the capture-state check at the swap boundary.

Windows Command Prompt, from the repository directory:

```bat
set "POCKETHLE_COLOR_CAPTURE=%CD%\color-captures"
target\release\pockethle-gui.exe
```

In a second Command Prompt opened in the same repository directory, once the
camera is stationary at the desired scene:

```bat
type nul > color-captures\capture.request
```

Each request writes three files with one timestamp/sequence stem:

- `.render.png`: logical RGBA render readback before display publication. An
  RGB565 EGL attachment has already quantized its rendering; this capture does
  not reconstruct discarded precision. Use the RGBA8888-only profile to test
  an RGBA attachment and check `render_format` in the JSON.
- `.presentation.png`: CPU reference for that same publication, including its
  display color conversion and backlight, before frontend filters, rotation,
  UI overlays and host-window composition. It is not a window screenshot.
- `.json`: dimensions, render format, active backend, requested guest dithering
  state and completed-presentation count. Dithering state is not proof that the
  backend implements it.

Start with internal resolution 1x, no frontend filter and neutral backlight to
compare corresponding pixels directly. Higher-density presentation can have
larger dimensions than the logical render capture. Both software and GPU paths
are supported. A requested capture synchronously reads/encodes images and can
cause a short pause; do not use its frame timing as a performance measurement.
Errors are logged without turning diagnostics into a guest EGL error.
Disable for subsequent launches with `set "POCKETHLE_COLOR_CAPTURE="`.

[Recorded paired-capture validation](history/GRAPHICS-EVIDENCE.md#paired-color-capture-and-rgba-precision).

## Preserve the selected EGL color precision

The per-game RGBA8888-only option controls the advertised EGL catalog. It does
not turn RGB565 rendering into 32-bit rendering after the fact. Presentation
now follows the actual EGL attachment: an RGBA8888 attachment retains its RGB
bytes until host filtering/backlight, while a real RGB565 attachment keeps the
existing 16-bit display expansion. Host display alpha remains opaque.
This applies equally to default-selected RGBA configurations and the optional
profile; there is no game-name, texture or combiner-program test.

| Path | Presentation contract |
| --- | --- |
| Software EGL | Retain same-size RGBA presentation beside logical RGB565 memory. |
| GPU with CPU publication | Reuse native readback at 1x/scaled sizes; RGBA surfaces avoid display quantization. |
| Shared GPU, desktop | Immutable snapshot carries its source format; the display shader preserves RGBA or expands RGB565, then applies backlight. |
| Shared GPU, Android | Same shader and format policy through the synchronized JNI callback; rebuild native libraries and APK together. |
| Deferred CPU read/capture | Optional RGBA presentation is valid even at logical size; reads retain GPU authority and publication identity. |
| Guest GAPI memory and IPS | Logical RGB565 conversion and the existing logical-pixel IPS definition remain. |
| Screenshots, recording, filters | Frontend presentation snapshots retain RGBA; CLI display PPM captures now use presentation pixels too. Logical snapshot_ppm remains a separate memory diagnostic. |
| Real CPU drawing | CPU/GDI/GAPI writes invalidate older alternate/GPU images and win; the next EGL swap can publish RGBA again. |

SIP/shell-menu and system-video composition keep their established logical
CPU composition policy; they can select a 16-bit composite while active. This
change does not introduce a high-color GDI renderer or a mixed-precision overlay
engine. An old RGBA image must never cover a newer CPU drawing operation.

The shader change adds no GPU readback to shared display. CPU publication now
retains/transfers four-byte presentation pixels for RGBA surfaces, including at
1x; this costs buffer space/bandwidth compared with packed two-byte display
pixels. A 1x shared RGBA materialization downloads RGBA once and packs the guest
RGB565 copy on the CPU. Scaled paths retain their established logical reduction
and separate native presentation preparation.

### Snapshot-reference test correction

[RGB565 fixture investigation](history/GRAPHICS-EVIDENCE.md#rgb565-snapshot-fixture-correction).

## Persistent programmable checkpoints

Explicit checkpoints read live EGL resources and rebuild them on their owning
context thread. See [graphics checkpoint ownership and restoration](SNAPSHOTS.md#graphics-and-performance)
for attachment identity, uniform locations and ES transfers.

## GDI bitmap brushes

CreatePatternBrush copies the source bitmap into a process-owned brush. Brush
and bitmap lifetimes are independent. Colour patterns repeat in device
coordinates; monochrome patterns resolve zero bits using the destination DC's
text colour and one bits using its background colour. SetBrushOrgEx records the
DC origin, including SaveDC/RestoreDC state.

FillRect, PatBlt, BitBlt/StretchBlt pattern operands, polygons, rectangles,
ellipses and rounded rectangles share the same brush sampler and existing clip,
coverage, DIB synchronization and pixel-authority paths. Solid fills and SRCCOPY
retain their row-oriented fast paths. No application-specific branch is used.
Owned brush pixels and DC origins are included in the WinCE snapshot section.

References: [Windows CE 3 CreatePatternBrush](https://learn.microsoft.com/previous-versions/ms959964(v=msdn.10))
and [SetBrushOrgEx](https://learn.microsoft.com/previous-versions/ms961460(v=msdn.10)).

Eight-bit `CreateBitmap` DDBs retain palette indices separately from their RGB565
cache. Unlike an indexed DIB, their colours come from the drawing DC's current
palette. Source blits resolve that cache with the source DC; bitmap brushes
retain their own index copy and sample the destination DC palette. No global
palette or application-specific colour correction is used. This distinction is
required by V-Rally's full-frame pattern brushes. `SetBitmapBits` preserves
WORD-aligned DDB rows and palette-relative indices.


## GDI frame primitives

DrawEdge, DrawFrameControl and DrawFocusRect draw through the requested DC and
its existing clip/DIB synchronization path. Rectangular raised/sunken edges and
common caption, menu, scroll and button symbols use the same system palette as
GetSysColor. Focus outlines XOR destination pixels, so drawing twice restores
the original image. Unsupported diagonal edges and unknown symbol/flag combinations
fail instead of returning a successful no-op. The rasterizer is shared with both
frontends; it does not select a classic-desktop profile or change window geometry.

BF_ADJUST outputs are checked before drawing. Empty or fully clipped work returns without acquiring CPU write authority. IntersectClipRect, ExcludeClipRect
and GetClipBox operate on DC metadata without materializing screen pixels;
SaveDC/RestoreDC and existing GDI snapshots retain that clip state. No new graphics
snapshot representation is needed. The rectangular frame rasterizer is reusable
by future classic-window controls without importing a second renderer.

References: [DrawEdge (CE5)](https://learn.microsoft.com/en-us/previous-versions/windows/embedded/aa452968(v=msdn.10))
and [EndDeferWindowPos (CE5)](https://learn.microsoft.com/en-us/previous-versions/windows/embedded/aa453037(v=msdn.10)).

## System image-list drag presentation

Image-list overlays share one resolver for API drawing and native controls. A drag
copies its source into one temporary system-owned list. The frame compositor draws
the transparent drag image after application windows, using the destination pixels
for alpha and invert masks. In a multi-process CE desktop this happens in the shared
compositor, so transparency reveals the final desktop rather than the source
window's background. Ordinary game rendering keeps its existing presentation path.
