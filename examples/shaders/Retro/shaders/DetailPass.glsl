#pragma parameter DETAIL "Detail strength" 0.2 0.0 1.0 0.05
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
uniform sampler2D Texture;
out vec4 FragColor;
uniform vec2 TextureSize;
#ifdef PARAMETER_UNIFORM
uniform float DETAIL;
#else
#define DETAIL 0.2
#endif
void main() {
    vec2 d = 1.0 / TextureSize;
    vec4 c = texture(Texture, uv);
    vec3 n = texture(Texture, uv + vec2(d.x, 0.0)).rgb
           + texture(Texture, uv - vec2(d.x, 0.0)).rgb
           + texture(Texture, uv + vec2(0.0, d.y)).rgb
           + texture(Texture, uv - vec2(0.0, d.y)).rgb;
    vec3 detail = clamp(c.rgb - 0.25 * n, vec3(-0.15), vec3(0.15));
    FragColor = vec4(clamp(c.rgb + DETAIL * detail, 0.0, 1.0), c.a);
}
#endif
