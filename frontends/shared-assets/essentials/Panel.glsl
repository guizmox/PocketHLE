#pragma parameter GRID "Pixel grid" .39 0 1 .01
#pragma parameter MASK "RGB stripes" .23 0 1 .01
#pragma parameter LEAK "Black lift" .055 0 .25 .005
#pragma parameter LIGHT "Backlight" 1.12 .6 1.6 .01
#pragma parameter WARM "Temperature" -.16 -1 1 .01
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
uniform float GRID, MASK, LEAK, LIGHT, WARM, POWER;

uniform vec2 OutputSize;
void main() {
    vec4 src = texture(Texture, uv);
    vec2 scale = OutputSize / TextureSize;
    vec2 cell = fract(uv * TextureSize);
    // Fade out unsupported frequencies instead of drawing an unstable subpixel grid.
    vec2 gap = smoothstep(vec2(0.0), vec2(0.23), abs(cell - 0.5) - 0.24);
    gap *= smoothstep(vec2(1.6), vec2(3.0), scale);
    float stripe = mod(floor(uv.x * OutputSize.x), 3.0);
    vec3 rgb = 1.0 - step(vec3(0.5), abs(vec3(0, 1, 2) - stripe));
    vec3 c = mix(vec3(LEAK), vec3(1.0), src.rgb) * LIGHT;
    c *= 1.0 - GRID * max(gap.x, gap.y);
    c *= 1.0 + MASK * (rgb - 0.5);
    c *= 1.0 + WARM * vec3(0.15, 0.025, -0.15);
    FragColor = vec4(mix(src.rgb, clamp(c, 0.0, 1.0), POWER), src.a);
}
#endif
