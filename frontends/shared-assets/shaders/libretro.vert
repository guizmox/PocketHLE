// Adapt the standard Libretro inputs to the existing full-screen triangle.
#undef main
uniform vec2 u_origin;
uniform vec2 u_dx;
uniform vec2 u_dy;
void main() {
    vec2 p = vec2(gl_VertexID == 1 ? 3.0 : -1.0, gl_VertexID == 2 ? 3.0 : -1.0);
    vec2 uv = vec2(p.x + 1.0, 1.0 - p.y) * 0.5;
    VertexCoord = vec4(p, 0.0, 1.0);
    TexCoord = vec4(u_origin + uv.x * u_dx + uv.y * u_dy, 0.0, 1.0);
    pocketVertex();
}
