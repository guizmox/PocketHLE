// At small scales emulate a display mask rather than undersampling the grid.
vec3 pocketEffect(vec3 color, vec2 uv, vec2 texel) {
    vec2 pos = uv / texel;
    vec2 width = max(fwidth(pos), vec2(0.0001));
    float aligned = 1.0 - smoothstep(0.33334, 0.5, max(width.x, width.y));
    // Center a grid line on a pixel even at integer magnification.
    vec2 border = abs(fract(pos - 0.5 * width) - 0.5);
    vec2 grid = smoothstep(vec2(0.5) - 0.95 * width, vec2(0.5), border);
    vec2 mask = 1.0 - step(vec2(1.0), mod(gl_FragCoord.xy, 3.0));
    vec2 line = mix(mask, grid, aligned);
    return color * (1.0 - 0.32 * max(line.x, line.y));
}
