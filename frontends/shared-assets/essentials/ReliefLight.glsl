// Treat local luminance as height. No depth buffer or scene geometry required.
#pragma parameter MICRO "Fine relief" 1.15 0 4 0.05
#pragma parameter MID "Medium relief" 0.44 0 4 0.01
#pragma parameter BROAD "Broad relief" 0.72 0 3 0.01
#pragma parameter RADIUS "Relief radius" 2.8 1.2 7 0.1
#pragma parameter REVERSE "Invert relief" 0 0 1 1
#pragma parameter NORMAL "Normal smoothing" 0.65 0 1 0.01
#pragma parameter ANGLE "Light angle" 42 -180 180 1
#pragma parameter LIFT "Light elevation" 38 5 85 1
#pragma parameter FILL "Second light" 0.30 0 2 0.01
#pragma parameter FILL_AZ "Second angle" -125 -180 180 1
#pragma parameter FILL_EL "Second elevation" 24 5 85 1
#pragma parameter SHADOW "Micro shadows" 0.42 0 3 0.01
#pragma parameter DIST "Shadow reach" 3 1 10 0.1
#pragma parameter CAVITY "Crevice shade" 0.65 0 2 0.01
#pragma parameter DETAIL "Local contrast" 0.38 0 1.5 0.01
#pragma parameter GUARD "Edge protection" 0.82 0 1 0.01
#pragma parameter TONE "Dark - / bright +" 0 -1 1 0.01
#pragma parameter CHROMA "Muted - / vivid +" 0 -1 1 0.01
#pragma parameter GLOSS "Specular light" 0.62 0 3 0.01
#pragma parameter FOCUS "Gloss focus" 24 4 96 1
#pragma parameter ROUGH "Roughness" 0.18 0 1 0.01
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

uniform float MID, REVERSE, NORMAL, FILL, FILL_AZ, FILL_EL;
uniform float SHADOW, DIST, TONE, CHROMA, ROUGH;

float value(vec3 c) { return dot(c, vec3(0.2126, 0.7152, 0.0722)); }
vec3 sampleAt(vec2 delta) { return texture(Texture, uv + delta / TextureSize).rgb; }
vec3 lit(vec3 c) {
    return c * smoothstep(KNEE - 0.09, KNEE + 0.09, value(c));
}
vec3 pairLight(vec2 v) { return lit(sampleAt(v)) + lit(sampleAt(-v)); }

// Signed selector. Zero leaves every pixel eligible, either end narrows the band.
float selectBand(float channel, float control) {
    float x = control < 0.0 ? 1.0 - channel : channel;
    float cutoff = abs(control);
    return smoothstep(cutoff - 0.44, cutoff, x);
}

vec3 direction(float angle, float elevation) {
    float az = radians(angle), el = radians(elevation);
    return vec3(cos(el)*vec2(cos(az), -sin(az)), sin(el));
}

// Subtract the response of a flat surface so highlights track the inferred normals.
float glint(vec3 normal, vec3 light, float exponent) {
    vec3 h = normalize(light + vec3(0, 0, 1));
    return max(pow(clamp(dot(normal, h), 0.0, 1.0), exponent) - pow(h.z, exponent), 0.0);
}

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
    float saturation = max(src.r, max(src.g, src.b)) - min(src.r, min(src.g, src.b));
    float mask = selectBand(l, TONE) * selectBand(saturation, CHROMA);
    float polarity = REVERSE >= 0.5 ? -1.0 : 1.0;

    // Blend the central difference with a 3x3 Scharr gradient for diagonal detail.
    if (NORMAL > 0.0) {
        float nw = value(sampleAt(-x-y)), ne = value(sampleAt(x-y));
        float sw = value(sampleAt(-x+y)), se = value(sampleAt(x+y));
        vec2 corners = vec2(nw + sw - ne - se, nw + ne - sw - se);
        fine = mix(fine, (10.0*fine + 3.0*corners) / 16.0, NORMAL);
    }
    vec2 slope = MICRO*fine + BROAD*wide*0.55;
    if (MID > 0.0) {
        float r = sqrt(RADIUS);
        vec2 middle = vec2(value(sampleAt(-r*x) - sampleAt(r*x)),
                           value(sampleAt(-r*y) - sampleAt(r*y)));
        slope += MID * middle / r;
    }
    vec3 normal = normalize(vec3(protect * polarity * slope, 1.0));
    vec3 light = direction(ANGLE, LIFT);
    float diffuse = dot(normal, light) - light.z;
    float exponent = mix(FOCUS, 2.0, ROUGH * ROUGH);
    float spec = glint(normal, light, exponent);
    if (FILL > 0.0) {
        vec3 fill = direction(FILL_AZ, FILL_EL);
        diffuse += FILL * (dot(normal, fill) - fill.z);
        spec += FILL * glint(normal, fill, exponent);
    }
    spec *= mask * (1.0 - 0.9*ROUGH) * smoothstep(0.08, 0.72, l);
    float shadow = 0.0;
    if (SHADOW > 0.0) {
        // Test two heights along the primary light ray, with a bias against grain.
        vec2 ray = normalize(light.xy) * DIST;
        float rise = 0.035 * DIST * light.z / length(light.xy);
        float nearH = polarity * (value(sampleAt(0.5*ray)) - l) - 0.5*rise;
        float farH = polarity * (value(sampleAt(ray)) - l) - rise;
        shadow = SHADOW * smoothstep(0.015, 0.24, max(nearH, farH));
    }
    vec3 col = src.rgb;
    if (FRINGE > 0.0) {
        vec2 p = uv * 2.0 - 1.0;
        vec2 offset = FRINGE * p * min(1.0, dot(p,p));
        col.rb = vec2(sampleAt(offset).r, sampleAt(-offset).b);
    }
    float shade = DETAIL*hollow + CAVITY*max(0.0, polarity*(value(a+b+c+d)*0.25-l));
    float relief = diffuse - protect*min(0.85, 0.42*shadow);
    col = max(col*(1.0 + mask*relief) - mask*clamp(protect*shade, -0.10, 0.16), 0.0);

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
