# Compatible shaders

Download the [tested Libretro GLSL archive](https://github.com/libretro/glsl-shaders/archive/69d34290a8bb300764b7fcf4171c820874c6e09a.zip) and extract it. Keep the folders intact.
In **Shaders → Import shader or graphics pack**, select a **.glslp** file.
On Android, choose each requested source from the extracted archive.
Choose it under **Display shader** for the game. See [shader controls](OPTIONS.md#shaders).

## Start here

| Look | File in the extracted archive |
| --- | --- |
| Handheld LCD pixels | `handheld/lcd-grid.glslp` |
| CRT curvature and bloom | `crt/crt-lottes.glslp` |
| CRT with interlace detection | `crt/crt-geom.glslp` |
| Soft CRT scanlines | `crt/crt-blurPi-soft.glslp` |
| Sharper 3D textures | `sharpen/adaptive-sharpen.glslp` |
| Upscaling | `fsr/fsr.glslp` |
| Horizontal and vertical resampling | `windowed/lanczos3-fast.glslp` |

## Reading the results

**148** presets passed on Desktop, **139** of them also on ES.
For slower devices, try a single pass first. In software rendering,
`crt/crt-mattias.glslp` was especially slow. `PH-slow-bilateral.glslp` is
also demanding. `PH-4xScaleHQ.glslp` can exceed the 64 MiB intermediate
texture budget at large input sizes. Try `PH-2xScaleHQ.glslp` instead.

**Desktop + ES** passed desktop OpenGL, OpenGL ES and the Android renderer
on a Linux host with Mesa. **Desktop** passed desktop OpenGL only.
These labels describe the host renderer. Games using GLES 1.x or GLES 2.0
can use the same [display presets](OPTIONS.md#shaders).
Tests covered import, compilation and drawing an image. Results depend on
your GPU and driver. They do not measure speed or visual accuracy on a phone.
A preset can look neutral at its defaults or at a particular scale.
Stereoscopic presets assume a matching display or input layout. They cannot
recover a second camera view from a flat image.

**Controls** counts the settings exposed in Tune Shader. Zero means the preset
has no adjustable parameters. All entries process the whole game image,
including the game's own text. [Format limits](../examples/shaders/README.md#libretro-glsl)
explain common import failures.

## Direct imports

96 of 623 original presets passed on Desktop, including 88 that also passed on ES.
Paths start in the extracted folder containing `stock.glsl`.

| Preset | Tested on | Passes | Controls |
| --- | --- | ---: | ---: |
| `bilinear.glslp` | Desktop + ES | 1 | 0 |
| `blurs/gizmo-composite-blur.glslp` | Desktop + ES | 1 | 5 |
| `borders/color-grid.glslp` | Desktop + ES | 1 | 14 |
| `borders/mudlord.glslp` | Desktop + ES | 1 | 21 |
| `borders/shiny-iterations.glslp` | Desktop + ES | 1 | 14 |
| `borders/snow.glslp` | Desktop + ES | 1 | 15 |
| `borders/voronoi.glslp` | Desktop + ES | 1 | 12 |
| `borders/water.glslp` | Desktop + ES | 1 | 12 |
| `cel/advcartoon.glslp` | Desktop | 1 | 2 |
| `crt/crt-blurPi-soft.glslp` | Desktop + ES | 2 | 4 |
| `crt/crt-blurPi.glslp` | Desktop + ES | 2 | 4 |
| `crt/crt-caligari.glslp` | Desktop + ES | 1 | 5 |
| `crt/crt-cgwg-fast.glslp` | Desktop + ES | 1 | 2 |
| `crt/crt-easymode.glslp` | Desktop + ES | 1 | 17 |
| `crt/crt-geom.glslp` | Desktop + ES | 1 | 18 |
| `crt/crt-guest-sm.glslp` | Desktop + ES | 2 | 19 |
| `crt/crt-lottes-fast.glslp` | Desktop + ES | 1 | 8 |
| `crt/crt-lottes.glslp` | Desktop + ES | 1 | 13 |
| `crt/crt-mattias.glslp` | Desktop + ES | 1 | 2 |
| `crt/crt-nes-mini.glslp` | Desktop + ES | 1 | 3 |
| `crt/crt-nobody.glslp` | Desktop + ES | 1 | 5 |
| `crt/fakelottes-geom-mini.glslp` | Desktop + ES | 1 | 9 |
| `crt/fakelottes-geom.glslp` | Desktop + ES | 1 | 12 |
| `crt/fakelottes.glslp` | Desktop + ES | 1 | 10 |
| `crt/smuberstep-glow.glslp` | Desktop + ES | 1 | 8 |
| `crt/yee64.glslp` | Desktop + ES | 1 | 0 |
| `crt/yeetron.glslp` | Desktop + ES | 1 | 0 |
| `crt/zfast-composite.glslp` | Desktop + ES | 2 | 12 |
| `crt/zfast-crt.glslp` | Desktop + ES | 1 | 6 |
| `cubic/bicubic.glslp` | Desktop + ES | 1 | 2 |
| `cubic/catmull-rom.glslp` | Desktop + ES | 1 | 0 |
| `cubic/cubic.glslp` | Desktop + ES | 1 | 0 |
| `cubic/spline16-fast.glslp` | Desktop + ES | 2 | 1 |
| `ddt/ddt.glslp` | Desktop + ES | 1 | 0 |
| `deblur/sedi.glslp` | Desktop + ES | 1 | 1 |
| `deblur/simoneT-3d-2d-mixed.glslp` | Desktop | 1 | 2 |
| `denoisers/fast-bilateral.glslp` | Desktop + ES | 1 | 1 |
| `dithering/gendither.glslp` | Desktop + ES | 1 | 0 |
| `fsr/fsr-easu.glslp` | Desktop + ES | 1 | 0 |
| `fsr/fsr.glslp` | Desktop + ES | 2 | 1 |
| `handheld/ags001.glslp` | Desktop + ES | 2 | 4 |
| `handheld/bevel.glslp` | Desktop + ES | 1 | 3 |
| `handheld/dot.glslp` | Desktop + ES | 1 | 4 |
| `handheld/lcd-grid-v2-gba-color.glslp` | Desktop + ES | 2 | 16 |
| `handheld/lcd-grid-v2-gbc-color.glslp` | Desktop + ES | 2 | 16 |
| `handheld/lcd-grid-v2-nds-color.glslp` | Desktop + ES | 2 | 15 |
| `handheld/lcd-grid-v2-palm-color.glslp` | Desktop + ES | 2 | 15 |
| `handheld/lcd-grid-v2-psp-color.glslp` | Desktop + ES | 2 | 15 |
| `handheld/lcd-grid-v2-vba-color.glslp` | Desktop + ES | 2 | 16 |
| `handheld/lcd-grid-v2.glslp` | Desktop + ES | 1 | 15 |
| `handheld/lcd-grid.glslp` | Desktop + ES | 1 | 2 |
| `handheld/lcd3x.glslp` | Desktop + ES | 1 | 2 |
| `handheld/retro-v2.glslp` | Desktop + ES | 1 | 1 |
| `handheld/sameboy-lcd.glslp` | Desktop + ES | 1 | 3 |
| `handheld/zfast-lcd.glslp` | Desktop | 1 | 2 |
| `interpolation/aann.glslp` | Desktop + ES | 1 | 2 |
| `interpolation/controlled_sharpness.glslp` | Desktop | 1 | 1 |
| `interpolation/horizontal-linear.glslp` | Desktop + ES | 1 | 0 |
| `interpolation/pixellate.glslp` | Desktop | 1 | 1 |
| `interpolation/quilez.glslp` | Desktop + ES | 1 | 0 |
| `interpolation/sharp-bilinear-scanlines.glslp` | Desktop + ES | 1 | 3 |
| `interpolation/sharp-bilinear-simple.glslp` | Desktop + ES | 1 | 0 |
| `interpolation/sharp-bilinear.glslp` | Desktop + ES | 1 | 2 |
| `interpolation/smootheststep.glslp` | Desktop + ES | 1 | 0 |
| `interpolation/smuberstep.glslp` | Desktop + ES | 1 | 0 |
| `interpolation/uniform-nearest.glslp` | Desktop + ES | 1 | 1 |
| `interpolation/vertical-linear.glslp` | Desktop + ES | 1 | 0 |
| `misc/color_spaces.glslp` | Desktop + ES | 1 | 3 |
| `misc/convergence.glslp` | Desktop + ES | 1 | 7 |
| `nearest.glslp` | Desktop + ES | 1 | 0 |
| `pal/pal-r57shell-moire-only.glslp` | Desktop | 1 | 0 |
| `pixel-art-scaling/edge1pixel.glslp` | Desktop + ES | 1 | 0 |
| `pixel-art-scaling/edgeNpixels.glslp` | Desktop + ES | 1 | 1 |
| `sabr/sabr-hybrid-deposterize.glslp` | Desktop + ES | 1 | 2 |
| `sabr/sabr.glslp` | Desktop + ES | 1 | 0 |
| `scanlines/broadcast.glslp` | Desktop + ES | 1 | 4 |
| `scanlines/gdv-mini-scanlines.glslp` | Desktop + ES | 1 | 2 |
| `scanlines/res-independent-scanlines.glslp` | Desktop + ES | 1 | 6 |
| `scanlines/scanline-fract.glslp` | Desktop + ES | 1 | 3 |
| `scanlines/scanline.glslp` | Desktop + ES | 1 | 3 |
| `scanlines/scanlines-sine-abs.glslp` | Desktop + ES | 1 | 4 |
| `sharpen/adaptive-sharpen.glslp` | Desktop + ES | 1 | 1 |
| `stereoscopic-3d/anaglyph-to-side-by-side.glslp` | Desktop + ES | 1 | 10 |
| `stereoscopic-3d/sbs-flat-mobile-16x9.glslp` | Desktop + ES | 1 | 9 |
| `stereoscopic-3d/sbs-warp-mobile-16x9.glslp` | Desktop + ES | 1 | 9 |
| `stereoscopic-3d/side-by-side.glslp` | Desktop + ES | 1 | 9 |
| `vhs/mudlord-pal-vhs.glslp` | Desktop | 1 | 7 |
| `windowed/kaizer.glslp` | Desktop + ES | 1 | 6 |
| `windowed/lanczos2-fast.glslp` | Desktop + ES | 2 | 0 |
| `windowed/lanczos2.glslp` | Desktop + ES | 1 | 0 |
| `windowed/lanczos3-fast.glslp` | Desktop + ES | 2 | 1 |
| `windowed/lanczos3.glslp` | Desktop + ES | 1 | 0 |
| `windowed/lanczos4.glslp` | Desktop + ES | 1 | 0 |
| `xbr/xbr-lv2-3d.glslp` | Desktop | 1 | 6 |
| `xbr/xbr-lv3.glslp` | Desktop + ES | 1 | 5 |
| `xbrz/xbrz-freescale.glslp` | Desktop + ES | 1 | 0 |

## Optional descriptors

These 52 additional configurations use the original Libretro shader sources.
51 also passed on ES. For 3D games, try `PH-advanced-aa.glslp` or `Pocket-FXAA-Sharp.glslp`.
Copy the **files** in [examples/shaders/Libretro](../examples/shaders/Libretro)
beside `stock.glsl` in the extracted archive. Import the copied .glslp file from
there. Some PH files add a final bilinear pass to fit the viewport. The Pocket files select
or combine existing passes. Keep the archive's original subfolders and licences.

| Preset | Tested on | Passes | Controls |
| --- | --- | ---: | ---: |
| `PH-2xsal-level2-crt.glslp` | Desktop + ES | 2 | 5 |
| `PH-2xsal.glslp` | Desktop + ES | 2 | 0 |
| `PH-2xScaleHQ.glslp` | Desktop + ES | 2 | 0 |
| `PH-4xbrz-linear.glslp` | Desktop + ES | 2 | 0 |
| `PH-4xsal-level2-crt.glslp` | Desktop + ES | 3 | 5 |
| `PH-4xsal-level2-hq.glslp` | Desktop + ES | 3 | 0 |
| `PH-4xsal-level2.glslp` | Desktop + ES | 3 | 0 |
| `PH-4xScaleHQ.glslp` | Desktop + ES | 2 | 0 |
| `PH-4xsoft.glslp` | Desktop + ES | 3 | 3 |
| `PH-4xsoftSdB.glslp` | Desktop + ES | 3 | 3 |
| `PH-aa-shader-4-0-level2.glslp` | Desktop + ES | 3 | 3 |
| `PH-aa-shader-4-0.glslp` | Desktop + ES | 2 | 2 |
| `PH-advanced-aa.glslp` | Desktop + ES | 2 | 2 |
| `PH-agb001.glslp` | Desktop + ES | 2 | 0 |
| `PH-cbod_v1.glslp` | Desktop + ES | 3 | 0 |
| `PH-epx.glslp` | Desktop + ES | 2 | 0 |
| `PH-fxaa-linear.glslp` | Desktop + ES | 2 | 0 |
| `PH-gauss_4tap.glslp` | Desktop + ES | 3 | 2 |
| `PH-gba-color.glslp` | Desktop + ES | 2 | 1 |
| `PH-gbc-color.glslp` | Desktop + ES | 2 | 1 |
| `PH-gbc-gambatte-color.glslp` | Desktop + ES | 2 | 0 |
| `PH-gdapt.glslp` | Desktop + ES | 3 | 5 |
| `PH-hq2x-halphon.glslp` | Desktop + ES | 2 | 0 |
| `PH-median_3x3.glslp` | Desktop + ES | 2 | 0 |
| `PH-median_5x5.glslp` | Desktop + ES | 2 | 0 |
| `PH-mmpx.glslp` | Desktop + ES | 2 | 0 |
| `PH-nds-color.glslp` | Desktop + ES | 2 | 0 |
| `PH-palm-color.glslp` | Desktop + ES | 2 | 0 |
| `PH-psp-color.glslp` | Desktop + ES | 2 | 0 |
| `PH-retro-v2-gba-color.glslp` | Desktop + ES | 2 | 2 |
| `PH-retro-v2-gbc-color.glslp` | Desktop + ES | 2 | 2 |
| `PH-reverse-aa.glslp` | Desktop + ES | 2 | 1 |
| `PH-scale2x.glslp` | Desktop + ES | 2 | 0 |
| `PH-scale2xplus.glslp` | Desktop + ES | 2 | 0 |
| `PH-scale2xSFX.glslp` | Desktop + ES | 2 | 3 |
| `PH-scale3x.glslp` | Desktop + ES | 2 | 0 |
| `PH-scale3xSFX.glslp` | Desktop | 2 | 3 |
| `PH-sharp-bilinear-2x-prescale.glslp` | Desktop + ES | 2 | 0 |
| `PH-slow-bilateral.glslp` | Desktop + ES | 2 | 2 |
| `PH-super-eagle.glslp` | Desktop + ES | 2 | 0 |
| `PH-vba-color.glslp` | Desktop + ES | 2 | 1 |
| `PH-xbr-hybrid.glslp` | Desktop + ES | 3 | 0 |
| `PH-xbr-lv3-aa-soft-fast.glslp` | Desktop + ES | 2 | 6 |
| `Pocket-color-mangler.glslp` | Desktop + ES | 1 | 18 |
| `Pocket-colorimetry.glslp` | Desktop + ES | 1 | 3 |
| `Pocket-deposterize.glslp` | Desktop + ES | 2 | 4 |
| `Pocket-edge-detect.glslp` | Desktop + ES | 1 | 2 |
| `Pocket-FXAA-Color.glslp` | Desktop + ES | 2 | 21 |
| `Pocket-FXAA-Sharp.glslp` | Desktop + ES | 2 | 1 |
| `Pocket-FXAA.glslp` | Desktop + ES | 2 | 0 |
| `Pocket-natural-vision.glslp` | Desktop + ES | 1 | 5 |
| `Pocket-simple_color_controls.glslp` | Desktop + ES | 1 | 21 |
