# PocketHLE shaders

See [shader controls](../../docs/OPTIONS.md#shaders) for import and preview.
For 3D materials, see [game-specific graphics packs](#game-specific-graphics-packs).
Before launching a game, try [PocketLCD.glsl](PocketLCD.glsl) on the sample
sky and road markings. Toggle **Show without shader** to compare grid lines
without losing settings.
For a two-pass example, import [DetailColor.glslp](Retro/DetailColor.glslp).
Adjust detail strength first, then color saturation. To check neutral output,
set detail to 0 and saturation to 1 and compare with Bilinear at the same size.
[Linear](Retro/Linear.glslp) and [Nearest](Retro/Nearest.glslp) use the
same source with different sampling. Compare them at a non-integer scale.

| File | Try it with | What to look for |
| --- | --- | --- |
| Detail.glsl | SMAA on 3D games | Sharper road and ground textures. Check for halos on text. |
| Vibrance.glsl | Muted scenes | Richer midtones with less boost on already saturated colors. |
| Deband565.glsl | RGB565 skies or fog | Softer color steps. Fine texture can soften too. |
| SoftGlow.glsl | Headlights, neon and bright effects | A short halo around highlights. Bright text also glows. |
| PocketLCD.glsl | Nearest | A three-pixel display mask at 2× and below, blending into a source-aligned grid at 3× and above. |

## PocketHLE effects

Use a simple filename of up to 64 ASCII letters, digits, spaces, underscores
or hyphens plus `.glsl`. Avoid a leading space. Supply one UTF-8 file up to
16 KiB. Use ASCII code and optional `//` comments. Keep the function body
straight-line, without nested blocks, loops, arrays, directives, includes,
extra uniforms or discard. PocketHLE supplies the GL version and entry point.

```glsl
vec3 pocketEffect(vec3 color, vec2 uv, vec2 texel) {
    return color;
}
```

`color` is the current filtered RGB value. `uv` is the normalized game
coordinate with rotation already applied. `texel` is the inverse input texture
size. Use `texture(u_frame, uv)` for extra samples. That texture includes any
SMAA or xBRZ preprocessing, before the final spatial reconstruction.
The display clamps RGB, preserves alpha and draws host controls separately.

Use `float z = pocketDepth(uv);` inside a PocketHLE effect to read raw
[window depth](../../docs/GPU.md#optional-window-depth) in [0, 1]. The helper
samples the nearest texel, clamps at the edges and handles the vertical flip.
Depth can be nonlinear, cleared or overwritten by the HUD. If the linked
effect reads depth, PocketHLE skips the entire effect on frames without it,
including previews.

Only load trusted code. The loader limits the format and size, but cannot
guarantee GPU runtime cost or driver behavior.

## Libretro GLSL

Keep the extracted directory structure. Use the same filename rules for
the UTF-8 `.glslp` (16 KiB). Set `shaders` to 1–4 and specify each `shaderN`
starting at zero. Use relative paths with forward slashes inside the preset
directory. Each source is limited to 64 KiB. Parent paths, includes,
references, external texture files, history and active frame counters are unsupported.

| Setting | Supported values |
| --- | --- |
| `filter_linearN` | `true` (default) or `false` |
| `wrap_modeN`, `mipmap_inputN` | `clamp_to_edge`, `false` |
| Intermediate `scale_typeN` | `source` (preceding image, default) or `viewport` |
| Intermediate `scaleN` | Integer 1–4 (default 1) |
| Final `scale_typeN`, `scaleN` | `viewport` (default), 1 |

Use `scale_type_xN` and `scale_type_yN` instead of `scale_typeN` to size axes
independently. A final axis can use `source` if the preceding pass already
produces the viewport dimension on that axis.

Use a combined `VERTEX` / `FRAGMENT` source with the declarations in
[Copy.glsl](Retro/shaders/Copy.glsl). The adapter also recognizes
`COMPAT_ATTRIBUTE vec4 COLOR;` as white and accepts a leading `#version 130`.
Each pass receives one `sampler2D Texture` and `int FrameDirection` set to 1.
The `vec2` uniforms `OrigInputSize` and `OrigTextureSize` describe the image
entering the chain. `InputSize`, `TextureSize` and `OutputSize` describe the
current pass. All dimensions use game orientation.
See [display memory and rendering](../../docs/GPU.md#display-size-and-filters).

Declare up to 32 float controls with `#pragma parameter ID "Label" default min max step`
and a matching uniform under `PARAMETER_UNIFORM`. The optional step defaults
to one hundredth of the range. Identical declarations share one value across
passes. The preset may list IDs in `parameters` separated by semicolons and
set values with `ID = number`. Per-game adjustments override those values.
See [DetailPass.glsl](Retro/shaders/DetailPass.glsl).

### Depth Atmosphere

Import [DepthAtmosphere.glslp](Retro/DepthAtmosphere.glslp) with
[its pass](Retro/shaders/DepthAtmosphere.glsl) in the adjacent `shaders/`
folder. On Android select that pass when prompted. Test in a running 3D GLES
game with a GPU filter. This single pass uses linear sampling and replaces
final spatial reconstruction. It applies a cool haze and a small background
blur. Set either strength to zero to disable that part.

Start with **Background blur** at zero. Adjust **Depth start** where haze
begins and **Depth end** where it reaches full strength. Try 0.3 and 0.8 if
nothing changes, or move both closer to 1 if most of the picture is hazy.
Reverse their order for reversed depth. Equal values give a hard threshold.
These are raw window values. Menus and HUDs can share the depth behind them.

This preset uses a PocketHLE extension to Libretro GLSL. Any pass may declare
`uniform sampler2D u_windowDepth;` (use `highp` on ES) alongside `Texture`.
It always samples the original window with GL row order. Flip Y once when
mapping top-down image coordinates. If any pass reads depth, the entire
preset needs it. Standard presets do not gain depth effects automatically.

### Presets to try

Extract [Libretro GLSL shaders](https://github.com/libretro/glsl-shaders/archive/69d34290a8bb300764b7fcf4171c820874c6e09a.zip)
and import one of the presets below. Keep its `shaders/` subdirectory alongside
it. Choose the `.glslp` file first, even for a single pass.

| Goal | Preset in the archive | Passes |
| --- | --- | --- |
| Upscale a low-resolution 3D scene and sharpen edges | `fsr/fsr.glslp` | 2 |
| Resample horizontal and vertical detail separately | `windowed/lanczos3-fast.glslp` | 2 |
| Emphasize fine texture detail | `sharpen/adaptive-sharpen.glslp` | 1 |
| Adjust CRT curvature, mask and bloom | `crt/crt-lottes.glslp` | 1 |
| Simulate a handheld display grid | `handheld/lcd-grid.glslp` | 1 |

The listed Libretro presets process the complete game image, including text and menus.
They have no access to scene depth or individual objects. For higher geometry
resolution in supported games, see [internal resolution](../../docs/GPU.md#internal-resolution).

Adaptive Sharpen works in its single-pass form. Its multipass variant uses
token pasting (`##`), which the adapter rejects for GLES portability, and
requires intermediate values outside the RGBA8 range.

## Game-specific graphics packs

Import [ChicaneBlue.phgfx](ChicaneBlue.phgfx) in **Emulator Options → Shaders**.
Select it under **Game Options → Shaders** for Chicane Shizmo (`GZGA200016`),
save and restart. In the starting grid sequence the orange car turns blue.
Select **Off** and restart to compare. The example contains no game assets.
A different release or texture can give a different result.

Version 1 uses one UTF-8 JSON file up to 16 KiB with the same filename
rules as display shaders and the extension `.phgfx`. It targets one
[fixed-function material](../../docs/GPU.md#native-draw-shaders).
It requires GPU rendering. Software and guest GLES 2.0 draws are unaffected.

- `game` is the exact library entry ID from `game.json`, independent of the file name.
- `material.texture` stores base width, height, numeric GL format and unsigned
  decimal CRC-32. Use the retained compressed blocks when available or
  decoded RGBA8 bytes otherwise. The author supplies the signature.
- `material.unit` is 0–3. Supply the texture environment (e.g. `Modulate`),
  alpha-test and blend flags. All matching objects share the edit.
- The three rows of `color` multiply the incoming RGB vector to produce
  red, green and blue. The optional `mask` holds three weights and a width.
  The mix factor is `smoothstep(0, width, dot(rgb, weights))`. The example
  swaps red and blue where red exceeds blue, retaining neutral highlights.
  Without a mask the matrix applies fully. Coefficients range from −8 to 8
  and width from 0.001 to 8. Alpha is unchanged.

The pack has no external files or executable shader source. The existing
`.glsl` and Libretro `.glslp` formats remain display effects.
