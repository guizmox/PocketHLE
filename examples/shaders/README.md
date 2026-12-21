# PocketHLE display shaders

See [shader controls](../../docs/OPTIONS.md#shaders) for import and selection.
Choose the preset file for the examples in `Retro/`. Both reference
`shaders/Copy.glsl`. At a non-integer scale, compare the smooth edges of
`Linear.glslp` with the distinct pixels of `Nearest.glslp`.

| File | Try it with | What to look for |
| --- | --- | --- |
| Detail.glsl | SMAA on 3D games | Sharper road and ground textures. Check for halos on text. |
| Vibrance.glsl | Muted scenes | Richer midtones with less boost on already saturated colors. |
| Deband565.glsl | RGB565 skies or fog | Softer color steps. Fine texture can soften too. |
| SoftGlow.glsl | Headlights, neon and bright effects | A short halo around highlights. Bright text also glows. |
| PocketLCD.glsl | Nearest at 3× or more | A grid aligned to source pixels. It fades at small scales. |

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
Only load trusted code. The loader limits the format and size, but cannot
guarantee GPU runtime cost or driver behavior.

## Single-pass Libretro GLSL

Use the same filename rules with `.glslp` for the UTF-8 preset (16 KiB).
Set `shaders = 1` and `shader0` to a relative `.glsl` path within the
extracted directory (64 KiB source). Use forward slashes. Optional keys are
`filter_linear0` (defaults to true), `wrap_mode0 = clamp_to_edge`,
`mipmap_input0 = false` and `scale_type0 = viewport`. Additional keys,
references, parent paths and includes are unsupported.

Use a combined `VERTEX` / `FRAGMENT` source with the declarations in
[Copy.glsl](Retro/shaders/Copy.glsl). The adapter also recognizes
`COMPAT_ATTRIBUTE vec4 COLOR;` as white and accepts a leading `#version 130`.
It supplies one `sampler2D Texture`, `vec2 InputSize`, `TextureSize` and
`OutputSize` in game orientation, and `int FrameDirection` set to 1.
Parameters use the shader's own fallback definitions. Active frame counters,
history, extra textures, intermediate scaling and additional passes are unsupported.

For example, try [Sharp Bilinear Simple](https://github.com/libretro/glsl-shaders/tree/69d34290a8bb300764b7fcf4171c820874c6e09a/interpolation)
from the Libretro collection. Keep its `shaders/` directory alongside the preset.
