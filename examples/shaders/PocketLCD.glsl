// Source-aligned grid. Fade automatically when the display is too small.
vec3 pocketEffect(vec3 color, vec2 uv, vec2 texel) {
    vec2 pos = uv / texel;
    vec2 width = max(fwidth(pos), vec2(0.0001));
    float visibility = 1.0 - smoothstep(0.24, 0.48, max(width.x, width.y));
    vec2 border = abs(fract(pos) - 0.5);
    vec2 line = smoothstep(vec2(0.5) - 0.65 * width, vec2(0.5), border);
    return color * (1.0 - 0.22 * visibility * max(line.x, line.y));
}
