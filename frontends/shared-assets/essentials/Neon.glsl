#pragma parameter THRESH "Glow threshold" .54 .05 .95 .01
#pragma parameter LIGHT "Neon intensity" 1.15 0 3 .01
#pragma parameter SIZE "Halo radius" 2 .5 6 .1
#pragma parameter STREAK "Horizontal flare" .55 0 2 .01
#pragma parameter BLACK "Black level" .13 0 .4 .01
#pragma parameter VIVID "Saturation" 1.42 0 2 .01
#pragma parameter PULSE "Pulse" 0 0 .35 .01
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
uniform float THRESH, LIGHT, SIZE, STREAK, BLACK, VIVID, PULSE, POWER;

float luma(vec3 c) { return dot(c, vec3(0.2126, 0.7152, 0.0722)); }

uniform int FrameCount;
vec3 lamp(vec2 pos) {
    vec3 c = texture(Texture, pos).rgb;
    return c * smoothstep(THRESH, 1.0, max(c.r, max(c.g, c.b)));
}
void main() {
    vec4 src = texture(Texture, uv);
    vec2 d = SIZE / TextureSize;
    vec2 x = vec2(d.x, 0), y = vec2(0, d.y);
    vec3 nearGlow = lamp(uv + x) + lamp(uv - x) + lamp(uv + y) + lamp(uv - y);
    vec3 wide = lamp(uv + 2.0 * d) + lamp(uv - 2.0 * d);
    d.x = -d.x;
    wide += lamp(uv + 2.0 * d) + lamp(uv - 2.0 * d);
    vec3 rays = lamp(uv + x * 5.0) + lamp(uv - x * 5.0);
    vec3 c = clamp((src.rgb - BLACK) / (1.0 - BLACK), 0.0, 1.0);
    c = max(mix(vec3(luma(c)), c, VIVID), 0.0);
    vec3 glow = LIGHT * (0.18 * nearGlow + 0.07 * wide) + 0.22 * STREAK * rays;
    glow *= 1.0 + PULSE * sin(6.283185 * float(FrameCount % 120) / 120.0);
    c += (1.0 - c) * (1.0 - exp(-glow));
    FragColor = vec4(mix(src.rgb, clamp(c, 0.0, 1.0), POWER), src.a);
}
#endif
