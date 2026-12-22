// Treat local luminance as height. No depth buffer or scene geometry required.
#pragma parameter MICRO "Fine relief" 1.15 0 4 0.05
#pragma parameter BROAD "Broad relief" 0.72 0 3 0.01
#pragma parameter RADIUS "Relief radius" 2.8 1.2 7 0.1
#pragma parameter ANGLE "Light angle" 42 -180 180 1
#pragma parameter LIFT "Light elevation" 38 5 85 1
#pragma parameter CAVITY "Crevice shade" 0.65 0 2 0.01
#pragma parameter DETAIL "Local contrast" 0.38 0 1.5 0.01
#pragma parameter GUARD "Edge protection" 0.82 0 1 0.01
#pragma parameter GLOSS "Specular light" 0.62 0 3 0.01
#pragma parameter FOCUS "Gloss focus" 24 4 96 1
#pragma parameter KNEE "Light threshold" 0.67 0.1 0.99 0.01
#pragma parameter GLOW "Bloom" 0.52 0 3 0.01
#pragma parameter STREAK "Lens flare" 0.45 0 3 0.01
#pragma parameter REACH "Flare length" 12 2 42 1
#pragma parameter STAR "Star rays" 0.26 0 2 0.01
#pragma parameter FRINGE "Chromatic fringe" 0.38 0 4 0.01
#pragma parameter WARM "Light warmth" 0.14 -1 1 0.01
#pragma parameter POWER "Strength" 1 0 1 0.01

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
uniform float MICRO, BROAD, RADIUS, ANGLE, LIFT, CAVITY, DETAIL, GUARD;
uniform float GLOSS, FOCUS, KNEE, GLOW, STREAK, REACH, STAR, FRINGE, WARM, POWER;

float value(vec3 c) { return dot(c, vec3(0.2126, 0.7152, 0.0722)); }
vec3 sampleAt(vec2 delta) { return texture(Texture, uv + delta / TextureSize).rgb; }
vec3 lit(vec3 c) {
    return c * smoothstep(KNEE - 0.09, KNEE + 0.09, value(c));
}
vec3 pairLight(vec2 v) { return lit(sampleAt(v)) + lit(sampleAt(-v)); }

void main() {
    vec4 src = texture(Texture, uv);
    vec2 x = vec2(1, 0), y = vec2(0, 1);
    vec3 n = sampleAt(-y), s = sampleAt(y), w = sampleAt(-x), e = sampleAt(x);
    vec3 a = sampleAt(-RADIUS*y), b = sampleAt(RADIUS*y);
    vec3 c = sampleAt(-RADIUS*x), d = sampleAt(RADIUS*x);
    vec2 fine = vec2(value(w-e), value(n-s));
    vec2 wide = vec2(value(c-d), value(a-b));
    float l = value(src.rgb);
    float hollow = value(n+s+w+e)*0.25 - l;
    // Keep silhouettes and UI strokes from casting strong embossed outlines.
    float edge = max(length(fine), 2.0 * abs(hollow));
    float protect = 1.0 - GUARD * smoothstep(0.17, 0.55, edge);
    vec2 slope = protect * (MICRO*fine + BROAD*wide*0.55);
    vec3 normal = normalize(vec3(slope, 1.0));
    float az = radians(ANGLE), el = radians(LIFT);
    vec3 light = vec3(cos(el)*vec2(cos(az), -sin(az)), sin(el));
    float diffuse = dot(normal, light) - light.z;
    vec3 halfDir = normalize(light + vec3(0, 0, 1));
    float spec = pow(max(dot(normal, halfDir), 0.0), FOCUS);
    spec = max(spec - pow(halfDir.z, FOCUS), 0.0) * smoothstep(0.08, 0.72, l);
    vec3 col = src.rgb;
    if (FRINGE > 0.0) {
        vec2 p = uv * 2.0 - 1.0;
        vec2 offset = FRINGE * p * min(1.0, dot(p,p));
        col.rb = vec2(sampleAt(offset).r, sampleAt(-offset).b);
    }
    float shade = DETAIL*hollow + CAVITY*max(0.0, value(a+b+c+d)*0.25-l);
    col = max(col*(1.0 + diffuse) - clamp(protect*shade, -0.10, 0.16), 0.0);

    // High-pass the light mask so large, uniformly bright skies don't emit streaks.
    vec3 halo = 0.125 * (lit(n)+lit(s)+lit(w)+lit(e)+lit(a)+lit(b)+lit(c)+lit(d));
    vec3 flare = vec3(0.0);
    if (STREAK > 0.0) {
        vec2 axis = x * REACH;
        flare = 0.26*pairLight(0.28*axis) + 0.16*pairLight(0.59*axis) + 0.08*pairLight(axis);
        flare = STREAK * max(flare - 0.6*halo, 0.0) * vec3(0.65, 0.84, 1.0);
    }
    if (STAR > 0.0) {
        vec2 ray = vec2(REACH*0.32);
        flare += STAR * max(0.25*(pairLight(ray)+pairLight(vec2(ray.x,-ray.y))) - halo, 0.0);
    }
    vec3 tint = 1.0 + WARM*vec3(0.38, 0.05, -0.42);
    vec3 energy = tint*(GLOW*halo + GLOSS*spec + flare);
    // Screen blend leaves highlight headroom even at high light intensities.
    col += max(1.0 - col, 0.0) * (1.0 - exp(-energy));
    FragColor = vec4(mix(src.rgb, clamp(col, 0.0, 1.0), POWER), src.a);
}
#endif
