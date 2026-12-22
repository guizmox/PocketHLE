#pragma parameter SHARP "Detail" 0.75 0 2 .05
#pragma parameter SMOOTHING "Deband" 0.32 0 1 .01
#pragma parameter CONTACT "Local shadows" 0 0 2 .05
#pragma parameter RELIEF "Relief" 0 0 1 .01
#pragma parameter VIB "Color boost" .18 0 1.5 .01
#pragma parameter CURVE "Contrast" .10 0 .65 .01
#pragma parameter GLOW "Highlight glow" 0 0 1.5 .01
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
uniform float SHARP, SMOOTHING, CONTACT, RELIEF, VIB, CURVE, GLOW, POWER;

float luma(vec3 c) { return dot(c, vec3(0.2126, 0.7152, 0.0722)); }

void main() {
    vec4 src = texture(Texture, uv);
    vec2 d = 1.0 / TextureSize;
    vec3 n = texture(Texture, uv - vec2(0, d.y)).rgb;
    vec3 s = texture(Texture, uv + vec2(0, d.y)).rgb;
    vec3 w = texture(Texture, uv - vec2(d.x, 0)).rgb;
    vec3 e = texture(Texture, uv + vec2(d.x, 0)).rgb;
    vec3 base = 0.25 * (n + s + w + e);
    vec3 diff = src.rgb - base;
    float edge = smoothstep(0.012, 0.075, length(diff));
    // Interpolate flat gradients, then enhance texture without outlining hard edges.
    vec3 c = src.rgb + mix(-SMOOTHING * diff, SHARP * clamp(diff, -0.07, 0.07), edge);
    c += RELIEF * clamp(luma(s + e - n - w), -0.12, 0.12);
    c *= 1.0 - CONTACT * clamp(-luma(diff), 0.0, 0.2);
    c = clamp(c, 0.0, 1.0);
    float rangeRGB = max(c.r, max(c.g, c.b)) - min(c.r, min(c.g, c.b));
    c += VIB * (c - luma(c)) * (1.0 - rangeRGB);
    c += CURVE * (smoothstep(0.0, 1.0, c) - c);
    c += GLOW * base * smoothstep(0.48, 0.95, luma(base)) * (1.0 - c);
    FragColor = vec4(mix(src.rgb, clamp(c, 0.0, 1.0), POWER), src.a);
}
#endif
