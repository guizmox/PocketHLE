#pragma parameter ZNEAR "Depth start" .90 0 1 .0001
#pragma parameter ZFAR "Depth end" 1 0 1 .0001
#pragma parameter FOG "Distance haze" .22 0 1 .01
#pragma parameter DOF "Background blur" 0 0 5 .1
#pragma parameter OCC "Contact shadow" .55 0 1 .01
#pragma parameter ZINK "Depth outline" 0 0 1 .01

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
uniform float ZNEAR, ZFAR, FOG, DOF, OCC, ZINK;

#ifdef GL_ES
uniform highp sampler2D u_windowDepth;
#else
uniform sampler2D u_windowDepth;
#endif
// Normalize window Z, including reversed ranges. This is a screen-space approximation.
float depthAt(vec2 pos) {
    ivec2 size = textureSize(u_windowDepth, 0);
    ivec2 q = clamp(ivec2(pos * vec2(size)), ivec2(0), size - 1);
    float z = texelFetch(u_windowDepth, ivec2(q.x, size.y - 1 - q.y), 0).r;
    return ZNEAR == ZFAR ? step(ZNEAR, z) : clamp((z - ZNEAR) / (ZFAR - ZNEAR), 0.0, 1.0);
}
void main() {
    vec4 src = texture(Texture, uv);
    float z = depthAt(uv);
    float shade = 0.0;
    float edge = 0.0;
    vec4 sum = vec4(src.rgb * 2.0, 2.0);
    for (int i = 0; i < 4; ++i) {
        vec2 axis = i < 2 ? vec2(1, 0) : vec2(0, 1);
        vec2 offset = axis * (i % 2 == 0 ? 1.0 : -1.0) / TextureSize;
        vec2 pos = uv + offset * max(1.0, z * DOF);
        float diff = z - depthAt(pos);
        shade += smoothstep(0.005, 0.065, diff) * (1.0 - smoothstep(0.12, 0.4, diff));
        edge = max(edge, abs(diff));
        if (DOF > 0.0) {
            float weight = 1.0 - smoothstep(0.05, 0.3, abs(diff));
            sum += vec4(texture(Texture, pos).rgb, 1.0) * weight;
        }
    }
    vec3 c = mix(src.rgb, sum.rgb / sum.a, min(1.0, DOF * z));
    c *= (1.0 - 0.25 * OCC * shade) * (1.0 - ZINK * smoothstep(0.04, 0.23, edge));
    FragColor = vec4(mix(c, vec3(0.75, 0.83, 0.94), FOG * z), src.a);
}
#endif
