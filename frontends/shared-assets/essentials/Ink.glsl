#pragma parameter WIDTH "Outline width" 1 .5 3 .1
#pragma parameter INK "Ink strength" .69 0 1 .01
#pragma parameter EDGE "Edge sensitivity" .24 .04 .65 .01
#pragma parameter LEVELS "Color levels" 14 3 32 1
#pragma parameter SHADOW "Shadow levels" 6 2 16 1
#pragma parameter SOFT "Texture smoothing" .6 0 1 .01
#pragma parameter SAT "Saturation" 1.24 0 2 .01
#pragma parameter SHINE "Highlight strength" .14 0 1 .01
#pragma parameter DOTS "Halftone" 0 0 1 .01
#pragma parameter HATCH "Hatching" 0 0 1 .01
#pragma parameter POWER "Strength" 1 0 1 .01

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
uniform vec2 TextureSize;
uniform float WIDTH, INK, EDGE, LEVELS, SHADOW, SOFT, SAT, SHINE, DOTS, HATCH, POWER;

float luma(vec3 c) { return dot(c, vec3(0.2126, 0.7152, 0.0722)); }

void main() {
    vec4 src = texture(Texture, uv);
    vec2 d = WIDTH / TextureSize;
    vec3 n = texture(Texture, uv - vec2(0, d.y)).rgb;
    vec3 s = texture(Texture, uv + vec2(0, d.y)).rgb;
    vec3 e = texture(Texture, uv + vec2(d.x, 0)).rgb;
    vec3 w = texture(Texture, uv - vec2(d.x, 0)).rgb;
    vec3 base = 0.25 * (n + s + e + w);
    float gradient = max(length(n - s), length(e - w));
    float edge = smoothstep(0.7 - EDGE, 0.98 - EDGE, gradient);
    vec3 c = mix(src.rgb, base, SOFT * (1.0 - edge));
    float y = luma(c);
    c = mix(vec3(y), c, SAT);
    c += 0.65 * (floor(y * SHADOW + 0.5) / SHADOW - y);
    c = floor(c * LEVELS + 0.5) / LEVELS;
    c += SHINE * smoothstep(0.68, 0.88, y) * (1.0 - c);
    vec2 pixel = uv * TextureSize;
    vec2 grid = vec2(pixel.x + pixel.y, pixel.x - pixel.y) / 6.0;
    float dotMask = 1.0 - smoothstep(0.12, 0.36, length(fract(grid) - 0.5));
    float line = smoothstep(0.45, 0.92, sin(grid.x * 6.283185));
    c *= 1.0 - DOTS * dotMask * (1.0 - y);
    c *= 1.0 - HATCH * line * (1.0 - smoothstep(0.1, 0.48, y));
    c = mix(c, vec3(0.025, 0.018, 0.045), edge * INK);
    FragColor = vec4(mix(src.rgb, clamp(c, 0.0, 1.0), POWER), src.a);
}
#endif
