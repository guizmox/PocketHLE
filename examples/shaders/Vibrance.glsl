// Lift muted colors and gently deepen midtone contrast.
vec3 pocketEffect(vec3 color, vec2 uv, vec2 texel) {
    float chroma = max(color.r, max(color.g, color.b)) - min(color.r, min(color.g, color.b));
    float luma = dot(color, vec3(0.2126, 0.7152, 0.0722));
    vec3 vivid = mix(vec3(luma), color, 1.0 + 0.24 * (1.0 - chroma));
    return vivid + 0.20 * vivid * (1.0 - vivid) * (vivid - 0.5);
}
