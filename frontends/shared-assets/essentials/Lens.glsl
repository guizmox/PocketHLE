#pragma parameter WARM "Warmth" .22 -1 1 .01
#pragma parameter TEAL "Cool shadows" .25 0 1 .01
#pragma parameter SAT "Saturation" 1.15 0 2 .01
#pragma parameter FILM "Film contrast" .26 0 1 .01
#pragma parameter BLOOM "Bloom" .35 0 2 .01
#pragma parameter RAYS "Light streaks" .1 0 2 .01
#pragma parameter SPEED "Radial speed" 0 0 1 .01
#pragma parameter FRINGE "Color fringe" 0 0 3 .05
#pragma parameter SHADE "Vignette" .2 0 1 .01
#pragma parameter GRAIN "Film grain" 0 0 .15 .005
#pragma parameter BARS "Letterbox" 0 0 .24 .005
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
uniform float WARM, TEAL, SAT, FILM, BLOOM, RAYS, SPEED, FRINGE, SHADE, GRAIN, BARS, POWER;

float luma(vec3 c) { return dot(c, vec3(0.2126, 0.7152, 0.0722)); }

uniform int FrameCount;
vec3 bright(vec2 pos) {
    vec3 c = texture(Texture, pos).rgb;
    return c * smoothstep(0.55, 0.94, luma(c));
}

void main() {
    vec4 src = texture(Texture, uv);
    vec2 p = uv - 0.5;
    float rim = smoothstep(0.035, 0.5, dot(p, p));
    vec2 d = 1.0 / TextureSize;
    vec3 c = src.rgb;
    if (SPEED > 0.0) {
        vec2 shift = p * SPEED * rim * 0.055;
        c = (3.0 * c + texture(Texture, uv - shift).rgb
           + texture(Texture, uv - 2.0 * shift).rgb + texture(Texture, uv - 3.0 * shift).rgb) / 6.0;
    }
    if (FRINGE > 0.0) {
        vec2 delta = 2.0 * p * rim * FRINGE * d;
        c.rb += vec2(texture(Texture, uv + delta).r, texture(Texture, uv - delta).b) - src.rb;
    }
    float y = luma(c);
    c = mix(vec3(y), c, SAT);
    c += WARM * vec3(0.215, 0.046, -0.21) * (0.25 + 0.75 * y);
    c += TEAL * vec3(-0.15, 0.062, 0.115) * (1.0 - y) * smoothstep(0.0, 0.2, y);
    c = mix(c, smoothstep(0.0, 1.0, c), FILM);
    vec2 t = 2.5 * d;
    vec3 halo = bright(uv + t) + bright(uv - t);
    t.x = -t.x;
    halo += bright(uv + t) + bright(uv - t);
    vec2 streak = vec2(8.0 * d.x, 0);
    halo = BLOOM * 0.25 * halo + RAYS * 0.5 * (bright(uv + streak) + bright(uv - streak));
    c += (1.0 - c) * halo;
    c *= 1.0 - SHADE * rim;
    vec2 cell = floor(uv * TextureSize) + float(FrameCount % 97);
    c += GRAIN * (fract(52.982 * fract(dot(cell, vec2(0.06711, 0.00584)))) - 0.5);
    c *= step(BARS, min(uv.y, 1.0 - uv.y));
    FragColor = vec4(mix(src.rgb, clamp(c, 0.0, 1.0), POWER), src.a);
}
#endif
