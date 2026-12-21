# PocketHLE display shaders

Extract the files, then use **Emulator Options → Shaders → Import shader**.
Choose one trusted `.glsl` at a time. During play use **Ctrl+F9** on Desktop
or **Menu → Shaders** on Android. See [shader controls](../../docs/OPTIONS.md#shaders).

| File | Try it with | What to look for |
| --- | --- | --- |
| Detail.glsl | SMAA on 3D games | Sharper road and ground textures. Check for halos on text. |
| Vibrance.glsl | Muted scenes | Richer midtones with less boost on already saturated colors. |
| Deband565.glsl | RGB565 skies or fog | Softer color steps. Fine texture can soften too. |
| SoftGlow.glsl | Headlights, neon and bright effects | A short halo around highlights. Bright text also glows. |
| PocketLCD.glsl | Nearest at 3× or more | A grid aligned to source pixels. It fades at small scales. |

## Writing one effect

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
