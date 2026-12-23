# PocketHLE-Reborn shaders

See [shader controls](../../docs/OPTIONS.md#shaders) for import, live tuning and removal.
Use trusted files. Size limits cannot guarantee GPU cost or driver behavior.
Use UTF-8. Shader and preset descriptors allow 16 KiB. See
[graphics packs](#game-specific-graphics-packs) for their separate limits.
Before the extension, use 1–64 ASCII letters, digits, spaces, underscores or
hyphens. Avoid a leading space.

| File | Try it with | What to look for |
| --- | --- | --- |
| Detail.glsl | SMAA on 3D games | Sharper road and ground textures. Check for halos on text. |
| Vibrance.glsl | Muted scenes | Richer midtones with less boost on already saturated colors. |
| Deband565.glsl | RGB565 skies or fog | Softer color steps. Fine texture can soften too. |
| SoftGlow.glsl | Headlights, neon and bright effects | A short halo around highlights. Bright text also glows. |
| PocketLCD.glsl | Nearest | A three-pixel display mask at 2× and below, blending into a source-aligned grid at 3× and above. |

## PocketHLE-Reborn effects

A `.glsl` effect supplies one function. Use ASCII code and optional `//`
comments. Avoid nested blocks, loops, arrays, directives, includes,
extra uniforms and discard. PocketHLE-Reborn supplies the GL version and entry point.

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

Use `float z = pocketDepth(uv);` inside a PocketHLE-Reborn effect to read raw
[window depth](../../docs/GPU.md#optional-window-depth) in [0, 1]. The helper
samples the nearest texel, clamps at the edges and handles the vertical flip.
Depth can be nonlinear, cleared or overwritten by the HUD. If the linked
effect reads depth, PocketHLE-Reborn skips the entire effect on frames without it.

## Libretro GLSL

Choose the `.glslp` descriptor first. Set `shaders` to 1–4 and specify each
`shaderN` starting at zero. Use relative paths with forward slashes inside
the preset directory. Each source is limited to 64 KiB. Parent paths,
includes, references, external textures, previous frames and sampling earlier
passes beyond the preceding image are unsupported.

Try [DetailColor](Retro/DetailColor.glslp) for two passes. Detail 0 and
saturation 1 should match Bilinear. Compare [Linear](Retro/Linear.glslp)
with [Nearest](Retro/Nearest.glslp) at a non-integer scale.

| Setting | Supported values |
| --- | --- |
| `filter_linearN` | `true` (default) or `false` |
| `wrap_modeN`, `mipmap_inputN` | `clamp_to_edge`, `false` |
| Intermediate `scale_typeN` | `source` (preceding image, default) or `viewport` |
| Intermediate `scaleN` | Integer 1–4 (default 1) |
| Final `scale_typeN`, `scaleN` | `viewport` (default), 1 |

Matching `scale_xN` and `scale_yN` can replace `scaleN`. Supply both and
omit `scaleN`. The same integer and final-pass limits apply.
Use `scale_type_xN` and `scale_type_yN` instead of `scale_typeN` to size axes
independently. A final axis can use `source` if the preceding pass already
produces the viewport dimension on that axis.

Use a combined `VERTEX` / `FRAGMENT` source with the declarations in
[Copy.glsl](Retro/shaders/Copy.glsl). The adapter also recognizes
`COMPAT_ATTRIBUTE vec4 COLOR;` as white and replaces a leading `#version`
of 110, 120, 130 or 140 with the host version.
Each pass samples `sampler2D Texture`. The host sets `int FrameDirection` to 1.
The optional `int FrameCount` starts at zero when the chain is built. It advances
once per new game image drawn by the chain. All passes and redraws of the same
image share that value. No previous image is required.
The `vec2` uniforms `OrigInputSize` and `OrigTextureSize` describe the image
entering the chain. `InputSize`, `TextureSize` and `OutputSize` describe the
current pass. All dimensions use game orientation.
See [display memory and rendering](../../docs/GPU.md#display-size-and-filters).

Declare up to 32 float controls with `#pragma parameter ID "Label" default min max step`
and a matching uniform under `PARAMETER_UNIFORM`. PocketHLE-Reborn reads these
declarations for the controls and leaves blank lines in their place before
compilation. Exported sources retain the declarations. IDs cannot reuse the
sampler, counter, direction or size uniforms above, `u_windowDepth`, `u_origin`, `u_dx`
or `u_dy`. Avoid structural keys such as `parameters`, `feedback_pass`, IDs
starting with `shader`, and indexed pass settings such as `scale0`.
The default step is one hundredth of the range. Identical
declarations share one value across passes. The preset may list IDs in `parameters` separated by semicolons and
set values with `ID = number`. Per-game adjustments override those values.
See [DetailPass.glsl](Retro/shaders/DetailPass.glsl).

### Depth Atmosphere

[DepthAtmosphere](Retro/DepthAtmosphere.glslp) applies haze and blur in
[one pass](Retro/shaders/DepthAtmosphere.glsl). Test during 3D gameplay with
[shared window depth](../../docs/GPU.md#optional-window-depth).

Start with **Background blur** at zero. Adjust **Depth start** where haze
begins and **Depth end** where it reaches full strength. Try 0.3 and 0.8 if
nothing changes, or move both closer to 1 if most of the picture is hazy.
Reverse their order for reversed depth. Equal values give a hard threshold.
These are raw window values. Menus and HUDs can share the depth behind them.

This preset uses a PocketHLE-Reborn extension to Libretro GLSL. Any pass may declare
`uniform sampler2D u_windowDepth;` (use `highp` on ES) alongside `Texture`.
It always samples the original window with GL row order. Flip Y once when
mapping top-down image coordinates. If any pass reads depth, the entire
preset needs it. Standard presets do not gain depth effects automatically.

### Presets to try

See the [shader catalogue](../../docs/COMPATIBLE-SHADERS.md) for the tested
archive, recommended presets and optional descriptors.

The listed Libretro presets process the complete game image, including text and menus.
They have no access to scene depth or individual objects. For higher geometry
resolution in supported games, see [internal resolution](../../docs/GPU.md#internal-resolution).

Adaptive Sharpen works in its single-pass form. Its multipass variant uses
token pasting (`##`), which the adapter rejects for GLES portability, and
requires intermediate values outside the RGBA8 range.

## Game-specific graphics packs

[ChicaneBlue.phgfx](ChicaneBlue.phgfx) turns the orange car blue on the
starting grid in Chicane Shizmo (`GZGA200016`). A different release may use
another texture. [ChicaneDuo.phgfx](ChicaneDuo.phgfx) also brightens the road.
[ChicaneTuned.phgfx](ChicaneTuned.phgfx) shifts the blue car to green using
the same mask. [ChicaneGloss](ChicaneGloss.phgfx) accents the orange paint
and darkens the road with cool highlights. [ChicaneNeon](ChicaneNeon.phgfx)
uses the same finishes with magenta bodywork and boosted highlights.
Use the [Desktop inspector](../../docs/OPTIONS.md#material-inspector-desktop)
to create a variant or [reimport edited captures](../../docs/OPTIONS.md#capture-a-route).
[PNG replacements](../../docs/OPTIONS.md#texture-replacement)
travel with the exported ZIP on Desktop and Android. The descriptor alone carries color rules only.

A [complete pack](../../docs/OPTIONS.md#complete-packs) ZIP contains
`pockethle.json` with `version` 1, `name` and `game` (library ID), plus
`<name>.phgfx`, `<name>.glslp`, the passes under `sources/` and optional
PNGs under `textures/`. The material file must target the manifest game.
The importer checks exact member names and rejects extra files.

A `.phgfx` file is JSON up to 384 KiB. Set `game` to the exact library entry ID
from `game.json`. Version 1 stores a single rule at the top level. Version 2
stores 1–512 rules in the `materials` array. Signatures must be unique.
[GLES 2.0](../../docs/GPU.md#gles-20-texture-packs) and GoForce 5500 packs use
`material.texture_only: true` on every entry. The editor saves unit 0, `Replace`,
both flags false and an identity color matrix. Only the GLES 2.0 editor applies color and
highlight adjustments to the PNG's RGB channels when creating the pack.
Guest lighting still runs on those pixels. Matching uses only the texture
key and applies to all units. Each texture-only entry requires one PNG in the
exported ZIP. At launch, a missing or unreadable image falls back to the
original texture without disabling other valid replacements.

For [fixed-function GPU materials](../../docs/GPU.md#native-draw-shaders)
omit `texture_only`. The first match wins per draw.

- `material.texture` stores base width, height, numeric GL format and unsigned
  decimal CRC-32. See [material matching](../../docs/GPU.md#material-matching)
  for the exact bytes to hash.
- `material.unit` is 0–3. Supply the texture environment (e.g. `Modulate`),
  alpha-test and blend flags. All matching objects share the edit.
- The three rows of `color` multiply the incoming RGB vector to produce
  red, green and blue. The optional `mask` holds three weights and a width.
  The mix factor is `smoothstep(0, width, dot(rgb, weights))`. The example
  swaps red and blue where red exceeds blue, retaining neutral highlights.
  Without a mask the matrix applies fully. Coefficients range from −8 to 8
  and width from 0.001 to 8. Alpha is unchanged.
- Version 2 rules may include `adjustments` in this order — brightness
  (−0.5 to 0.5), contrast (0–2), saturation (0–2), hue (−180 to 180 degrees),
  intensity (0–1) and red, green and blue gains (each 0–2). The neutral
  settings are `[0,1,1,0,1,1,1,1]`. Zero intensity restores the incoming RGB.
- Version 2 `highlights` is optional. Its first three values are additive RGB
  gains (0–1) and the last is a threshold (0–0.95). Each gain is multiplied
  by intensity and `smoothstep(threshold, 1, Y)`, where Y is the incoming RGB
  dotted with `[0.213, 0.715, 0.072]`. The mask covers the complete edit.
  Optional `highlight_tuning` stores a gain multiplier (0–5) and a replacement
  threshold (0–0.95). It requires `highlights`. Defaults use a multiplier of 1
  and the original threshold. Older builds reject packs with unknown fields.
