//! Host GL can run entirely on the CPU. Classify the driver once, while
//! creating the renderer, independently of the guest's compatibility profile.
#[derive(Clone, Debug)]
pub struct RendererInfo {
    pub name: String,
    pub hardware_accelerated: bool,
}

impl RendererInfo {
    pub(crate) fn host(name: String) -> Self {
        Self {
            hardware_accelerated: known_gpu(&name),
            name,
        }
    }

    pub(crate) fn software() -> &'static Self {
        static SOFTWARE: std::sync::LazyLock<RendererInfo> =
            std::sync::LazyLock::new(|| RendererInfo {
                name: "PocketHLE Software Rasterizer".into(),
                hardware_accelerated: false,
            });
        &SOFTWARE
    }
}

// GL_RENDERER has no portable acceleration bit. Prefer false negatives to
// advertising hardware on an unidentified driver or a software translation layer.
fn known_gpu(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    if [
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
    .any(|marker| name.contains(marker))
    {
        return false;
    }
    name.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| {
            matches!(
                word,
                "geforce" | "quadro" | "radeon" | "adreno" | "mali" | "powervr" | "immortalis"
            )
        })
        || name.starts_with("apple m") && name.as_bytes().get(7).is_some_and(u8::is_ascii_digit)
        || (name.contains("intel")
            && [
                "hd graphics",
                "iris",
                "arc(tm)",
                "arc graphics",
                "intel(r) graphics",
            ]
            .iter()
            .any(|family| name.contains(family)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_context_alone_does_not_imply_hardware() {
        for name in [
            "",
            "unknown",
            "Unidentified GL",
            "Mesa llvmpipe (LLVM 19.1.7, 256 bits)",
            "ANGLE (Google, Vulkan 1.3.0 (SwiftShader Device (Subzero)))",
            "ANGLE (Intel, Intel(R) UHD Graphics, Microsoft Basic Render Driver)",
            "Mesa softpipe",
            "Software Rasterizer (NVIDIA GeForce)",
            "GDI Generic",
            "Apple Metal Software Renderer",
        ] {
            assert!(!known_gpu(name), "{name}");
        }
        assert!(!RendererInfo::software().hardware_accelerated);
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
            "Apple M2",
        ] {
            assert!(known_gpu(name), "{name}");
        }
    }
}
