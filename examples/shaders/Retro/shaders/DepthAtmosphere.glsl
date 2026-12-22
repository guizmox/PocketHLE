// PocketHLE window depth. Swap the endpoints for reversed Z.
#pragma parameter HAZE "Haze strength" 0.45 0.0 1.0 0.01
#pragma parameter BLUR "Background blur (texels)" 1.0 0.0 2.0 0.05
#pragma parameter DEPTH_START "Depth start" 0.90 0.0 1.0 0.0001
#pragma parameter DEPTH_END "Depth end" 1.0 0.0 1.0 0.0001

#if defined(VERTEX)
#define COMPAT_ATTRIBUTE in
COMPAT_ATTRIBUTE vec4 VertexCoord;
COMPAT_ATTRIBUTE vec4 TexCoord;
uniform mat4 MVPMatrix;
out vec2 uv;
void main() {
    gl_Position = MVPMatrix * VertexCoord;
    uv = TexCoord.xy;
}
#elif defined(FRAGMENT)
in vec2 uv;
out vec4 FragColor;
uniform sampler2D Texture;
#ifdef GL_ES
uniform highp sampler2D u_windowDepth;
#else
uniform sampler2D u_windowDepth;
#endif
uniform vec2 TextureSize;
uniform float HAZE, BLUR, DEPTH_START, DEPTH_END;

float background(vec2 coord) {
    ivec2 size = textureSize(u_windowDepth, 0);
    ivec2 p = clamp(ivec2(coord * vec2(size)), ivec2(0), size - 1);
    float z = texelFetch(u_windowDepth, ivec2(p.x, size.y - 1 - p.y), 0).r;
    float span = DEPTH_END - DEPTH_START;
    if (span == 0.0) return step(DEPTH_START, z);
    return smoothstep(0.0, 1.0, (z - DEPTH_START) / span);
}

// Suppress foreground contributions at depth discontinuities.
vec4 tap(vec2 coord) {
    float weight = background(coord);
    return vec4(textureLod(Texture, coord, 0.0).rgb * weight, weight);
}

void main() {
    vec4 c = texture(Texture, uv);
    float amount = background(uv);
    if (BLUR > 0.0 && amount > 0.0) {
        vec2 d = BLUR * amount / TextureSize;
        vec4 sum = tap(uv + d) + tap(uv - d);
        d.x = -d.x;
        sum += tap(uv + d) + tap(uv - d);
        c.rgb = (2.0 * c.rgb + sum.rgb) / (2.0 + sum.a);
    }
    c.rgb = mix(c.rgb, vec3(0.72, 0.82, 0.93), HAZE * amount);
    FragColor = c;
}
#endif
