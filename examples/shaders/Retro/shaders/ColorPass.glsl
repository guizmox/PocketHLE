#pragma parameter SATURATION "Color saturation" 1.0 0.5 1.5 0.05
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
#ifdef PARAMETER_UNIFORM
uniform float SATURATION;
#else
#define SATURATION 1.0
#endif
void main() {
    vec4 c = texture(Texture, uv);
    float y = dot(c.rgb, vec3(0.2126, 0.7152, 0.0722));
    FragColor = vec4(clamp(mix(vec3(y), c.rgb, SATURATION), 0.0, 1.0), c.a);
}
#endif
