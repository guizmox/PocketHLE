// Smooth small RGB565 steps. Ignore large transitions to protect outlines.
vec3 pocketEffect(vec3 color, vec2 uv, vec2 texel) {
    vec2 dx = vec2(texel.x, 0.0), dy = vec2(0.0, texel.y);
    vec3 a = texture(u_frame, uv - dx).rgb - color;
    vec3 b = texture(u_frame, uv + dx).rgb - color;
    vec3 c = texture(u_frame, uv - dy).rgb - color;
    vec3 d = texture(u_frame, uv + dy).rgb - color;
    vec4 delta = vec4(dot(a,a), dot(b,b), dot(c,c), dot(d,d));
    vec4 weight = 1.0 - smoothstep(vec4(0.0014), vec4(0.0040), delta);
    return color + 0.18 * (a * weight.x + b * weight.y + c * weight.z + d * weight.w);
}
