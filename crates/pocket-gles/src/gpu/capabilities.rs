//! Derive rendering policy once from the current host context.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Capabilities {
    pub full_npot: bool,
    pub depth24: bool,
    pub native_max_level: bool,
    pub lod_derivatives: bool,
    pub native_fixed: bool,
}
impl Capabilities {
    pub fn detect(es: bool, version: &str, extensions: &str) -> Self {
        let has = |name: &str| extensions.split_whitespace().any(|e| e == name);
        let core = !es || version.starts_with("OpenGL ES 3.");
        Self {
            full_npot: core || has("GL_OES_texture_npot"),
            // Preserve 24-bit depth where available to avoid collapsing nearby layers.
            depth24: core || has("GL_OES_depth24"),
            native_max_level: core || has("GL_APPLE_texture_max_level"),
            lod_derivatives: !es || has("GL_OES_standard_derivatives"),
            native_fixed: es || has("GL_ARB_ES2_compatibility"),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn desktop_requires_an_explicit_fixed_point_extension() {
        let caps = Capabilities::detect(false, "4.6", "");
        assert!(caps.full_npot && caps.depth24 && caps.native_max_level && caps.lod_derivatives);
        assert!(!caps.native_fixed);
        assert!(Capabilities::detect(false, "4.6", "GL_ARB_ES2_compatibility").native_fixed);
    }
    #[test]
    fn es2_extensions_are_independent_and_match_whole_names() {
        let caps = Capabilities::detect(
            true,
            "OpenGL ES 2.0",
            "GL_OES_depth24_extra GL_OES_texture_npot
GL_APPLE_texture_max_level",
        );
        assert!(
            !caps.depth24
                && caps.full_npot
                && caps.native_max_level
                && !caps.lod_derivatives
                && caps.native_fixed
        );
    }
    #[test]
    fn es3_keeps_the_shader_extension_gate() {
        let caps = Capabilities::detect(true, "OpenGL ES 3.2 vendor", "");
        assert!(caps.depth24 && caps.full_npot && caps.native_max_level && !caps.lod_derivatives);
        assert!(
            Capabilities::detect(true, "OpenGL ES 3.0", "GL_OES_standard_derivatives")
                .lod_derivatives
        );
    }
}
