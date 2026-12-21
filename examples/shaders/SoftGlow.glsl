// Local highlight glow, four extra samples. No history or extra render target.
vec3 pocketEffect(vec3 color, vec2 uv, vec2 texel) {
    vec2 d = texel * 1.25;
    vec3 a = texture(u_frame, uv + d).rgb;
    vec3 b = texture(u_frame, uv - d).rgb;
    vec3 c = texture(u_frame, uv + vec2(d.x, -d.y)).rgb;
    vec3 e = texture(u_frame, uv + vec2(-d.x, d.y)).rgb;
    vec3 light = max(a - 0.64, 0.0) + max(b - 0.64, 0.0)
               + max(c - 0.64, 0.0) + max(e - 0.64, 0.0);
    return color + 0.14 * light * (1.0 - color);
}
