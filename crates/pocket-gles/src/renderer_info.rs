//! Host GL can run entirely on the CPU. Classify the driver once, while
//! creating the renderer, independently of the guest's compatibility profile.
#[derive(Clone, Debug)]
pub struct RendererInfo {
    pub name: String,
    pub acceleration: Acceleration,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Acceleration {
    pub rasterization: bool,
    pub transform_and_light: bool,
}

impl Acceleration {
    /// Inspect the linked general-purpose shader, not a draw-specific variant.
    pub(crate) fn detect(vendor: &str, name: &str, has_uniform: impl Fn(&str) -> bool) -> Self {
        let rasterization = known_gpu(vendor, name);
        let transform_and_light = rasterization
            && [
                "modelviewMatrix",
                "projectionMatrix",
                "normalMatrix",
                "lightingEnabled",
                "lightPositions[0]",
                "lightDiffuse[0]",
            ]
            .into_iter()
            .all(has_uniform);
        Self {
            rasterization,
            transform_and_light,
        }
    }
}

impl RendererInfo {
    pub(crate) fn software() -> &'static Self {
        static SOFTWARE: std::sync::LazyLock<RendererInfo> =
            std::sync::LazyLock::new(|| RendererInfo {
                name: "PocketHLE Software Rasterizer".into(),
                acceleration: Acceleration::default(),
            });
        &SOFTWARE
    }
}

// GL_RENDERER has no portable acceleration bit. Prefer false negatives to
// advertising hardware on an unidentified driver or a software translation layer.
fn known_gpu(vendor: &str, name: &str) -> bool {
    let name = name.trim().to_ascii_lowercase();
    let vendor = vendor.trim().to_ascii_lowercase();
    if matches!(name.as_str(), "" | "unknown" | "gdi generic")
        || [
            "llvmpipe",
            "softpipe",
            "swrast",
            "swiftshader",
            "software",
            "basic render",
            "warp",
            "lavapipe",
            "virtualbox",
            "virgl",
            "svga3d",
        ]
        .iter()
        .any(|marker| name.contains(marker) || vendor.contains(marker))
    {
        return false;
    }
    // Native driver vendors cover new models without a per-device list.
    // Mesa and ANGLE can expose a generic vendor, so also check the device.
    matches!(
        vendor.as_str(),
        "nvidia corporation"
            | "ati technologies inc."
            | "advanced micro devices, inc."
            | "intel"
            | "intel inc."
            | "qualcomm"
            | "arm"
            | "imagination technologies"
            | "apple"
    ) || name
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| {
            matches!(
                word,
                "nvidia"
                    | "geforce"
                    | "quadro"
                    | "radeon"
                    | "intel"
                    | "adreno"
                    | "mali"
                    | "powervr"
                    | "immortalis"
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_context_alone_does_not_imply_hardware() {
        for name in [
            "",
            "unknown",
            "Mesa llvmpipe (LLVM 19.1.7, 256 bits)",
            "ANGLE (Google, Vulkan 1.3.0 (SwiftShader Device (Subzero)))",
            "ANGLE (Intel, Intel(R) UHD Graphics, Microsoft Basic Render Driver)",
            "Mesa softpipe",
            "Software Rasterizer (NVIDIA GeForce)",
            "GDI Generic",
            "Apple Metal Software Renderer",
        ] {
            assert!(!known_gpu("NVIDIA Corporation", name), "{name}");
        }
        assert!(!known_gpu("Unidentified", "Unidentified GL"));
        assert!(!known_gpu("SwiftShader", "Adreno 650"));
        assert_eq!(
            RendererInfo::software().acceleration,
            Acceleration::default()
        );
    }

    #[test]
    fn rasterization_does_not_require_vertex_lighting() {
        let detect = |missing: &str| {
            Acceleration::detect("NVIDIA Corporation", "RTX A2000", |key| key != missing)
        };
        assert!(detect("").transform_and_light);
        for key in ["lightingEnabled", "modelviewMatrix", "lightPositions[0]"] {
            assert_eq!(
                detect(key),
                Acceleration {
                    rasterization: true,
                    transform_and_light: false
                }
            );
        }
        assert_eq!(
            Acceleration::detect("Mesa", "llvmpipe", |_| true),
            Acceleration::default()
        );
    }

    #[test]
    fn identifies_desktop_and_mobile_gpu_families() {
        for name in [
            "NVIDIA GeForce GTX 1650/PCIe/SSE2",
            "Mesa Intel(R) UHD Graphics 620 (KBL GT2)",
            "ANGLE (Intel, Intel(R) Iris(R) Xe Graphics Direct3D11)",
            "AMD Radeon RX 6600 (radeonsi, navi23, LLVM 19.1.7)",
            "Adreno (TM) 740",
            "Mali-G78",
            "Immortalis-G715",
            "PowerVR Rogue GE8320",
            "NVIDIA RTX A2000/PCIe/SSE2",
        ] {
            assert!(known_gpu("Mesa", name), "{name}");
        }
    }
}
