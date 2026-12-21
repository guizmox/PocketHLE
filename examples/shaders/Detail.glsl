// Gentle luma sharpening with local limits to protect text and silhouettes.
vec3 pocketEffect(vec3 color, vec2 uv, vec2 texel) {
    vec2 dx = vec2(texel.x, 0.0), dy = vec2(0.0, texel.y);
    vec3 n = texture(u_frame, uv - dy).rgb;
    vec3 s = texture(u_frame, uv + dy).rgb;
    vec3 e = texture(u_frame, uv + dx).rgb;
    vec3 w = texture(u_frame, uv - dx).rgb;
    vec3 center = texture(u_frame, uv).rgb;
    vec3 luma = vec3(0.2126, 0.7152, 0.0722);
    float detail = dot(center - 0.25 * (n + s + e + w), luma);
    float amount = 0.55 * (1.0 - smoothstep(0.10, 0.38, abs(detail)));
    return color + vec3(clamp(detail * amount, -0.045, 0.045));
}
