# Archived graphics validation excerpts

These excerpts come from the 20 November 2026 documentation audit and later
reviews. Measurements and pending validation describe their original runs.
Use [Graphics](../GPU.md) for current rendering contracts and
[the evidence index](../testing/README.md) for dated campaigns.

## Desktop input stutter

Windows GTX1650 keyboard validation reported about 60 received snapshots/s and
about 10 ms/s context-detach time, versus about 20 snapshots/s and 925 ms/s before.
These are one hardware reproduction and CPU wall-time observations, not a general
GPU benchmark. Intel UHD fullscreen also reproduced the original symptom.

The local egui 0.27.2 adaptation adds runtime repaint_on_input, default true and
not persisted. Eframe temporarily disables automatic input-follow-up repaints
for the image-driven root Run update, preserving explicit UI requests and
ordinary menu behavior. The fix does not remove glFlush, cache WGL lookups,
change fences or require a diagnostic launcher.

The controller complement changes SDL publication wakes while retaining every
analog value and button transition. The wheel/touch complement defers Run-mode
wheel and touch-Moved redraws; touch start/end/cancel remain immediate. These
complements require separate controller/touch hardware validation; the keyboard
measurements do not establish their behavior on every input device.
Android uses a separate frontend and is not covered by the eframe correction.

## Android shared presentation

Local validation covers native GL/GLES pixel/backlight/row-order equivalence,
a producer on another thread, three consumer recreations with retained-image
readback, bounded mailboxes, static-image CPU recovery, wire decoding and the ARM
runner regressions. Android UI/factory Kotlin sources are type-checked against
Android API classes. A complete APK and Samsung/ANGLE runtime validation are
still required; this is not a measured device FPS guarantee or recovery from a
real device-wide EGL_CONTEXT_LOST event.

## Android packed images

Validation compares all 65,536 colors for backlight 1..31, neutral fallback
values and odd-width rows against integer CPU results through native ES3 on
Mesa. Snapshot tests verify immutable packed bytes/brightness and unchanged
logical/high-resolution geometry; protocol and xBRZ-expansion tests preserve
legacy packets. Full APK/device validation remains pending. This extension is
not a claim to have resolved the separately reported 8 FPS at 1x versus 20 FPS
at 2x; those runs still need their presentation/readback diagnostics correlated.

## RGB565 snapshot fixture correction

The previously reported RGB565 snapshot/reduction discrepancy was traced to a
malformed test fixture. It set the renderer's RGB565 policy, then replaced the
actual attachment with GL_RGBA storage before taking an RGB565 snapshot. The
reference and snapshot consequently started from different color precisions.
The fixture now uploads in the actual attachment format, checks the GL error,
and also covers 320x240 at 2x on desktop GL and GLES. No RGB565 production
reduction arithmetic was changed to make this test pass. The corrected fixture
also passes against the unmodified production code of commit 9bebfb5b.

## Paired color capture and RGBA precision

The paired-capture regressions verify a real software EGL swap and a native-GL
swap using shared GPU publication, consumption of one request, PNG contents,
RGBA shade preservation, separate guest RGB565 bytes and publication identity. Native validation uses
Mesa llvmpipe; Windows device testing remains required. The regular WinCE API
suite passes with the optional native tests excluded.

The reported THPS2 pair established RGBA rendering followed by an unintended
RGB565 display reduction: a sampled floor region went from 209 colors to 16.
The fix preserves rendered bytes; it does not reconstruct colors already lost
in RGB565 textures or attachments and does not implement missing dithering.

## Snapshot block-read comparison

A Linux Mesa
development run over saved GLBenchmark 2.0, Street Duel and HTC Teeter sessions
measured approximately 0.9–1.0 seconds saved in read and decode with block reads.
The comparison used the same zlib files, with five measured restores per
variant after warm-up. Graphics replay dominated the sampled GLBenchmark restore.
