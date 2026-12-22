#pragma parameter FOCUS "Focus height" .56 0 1 .01
#pragma parameter BAND "Focus band" .12 0 .45 .01
#pragma parameter RADIUS "Lens blur" 3.2 0 6 .1
#pragma parameter PASTEL "Pastel" .18 0 .6 .01
#pragma parameter SAT "Saturation" 1.38 0 2 .01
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
uniform float FOCUS, BAND, RADIUS, PASTEL, SAT, POWER;

float luma(vec3 c) { return dot(c, vec3(0.2126, 0.7152, 0.0722)); }

void main() {
    vec4 src = texture(Texture, uv);
    float blur = smoothstep(BAND, BAND + 0.26, abs(uv.y - FOCUS));
    vec2 d = blur * RADIUS / TextureSize;
    vec3 sum = src.rgb * 2.0;
    for (int i = 0; i < 8; ++i) {
        float a = float(i) * 0.785398;
        sum += texture(Texture, uv + d * vec2(cos(a), sin(a))).rgb;
    }
    vec3 c = sum * 0.1;
    c = mix(vec3(luma(c)), c, SAT);
    c = mix(c, smoothstep(0.0, 1.0, c), 0.23);
    c += PASTEL * vec3(1.0, 0.88, 0.69) * (1.0 - c);
    FragColor = vec4(mix(src.rgb, clamp(c, 0.0, 1.0), POWER), src.a);
}
#endif
