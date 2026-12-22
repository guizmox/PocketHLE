//! Built-in presets use an ID outside the import filename alphabet.
//! Only known names can resolve to embedded assets, never to user files.
use pocket_library::shader_preset::Preset;

macro_rules! assets {
    ($($file:literal),+ $(,)?) => {
        pub const NAMES: &[&str] = &[$(concat!("@", $file, ".glslp")),+];
        fn descriptor(name: &str) -> Option<&'static [u8]> {
            match name {
                $(concat!("@", $file, ".glslp") => Some(include_bytes!(concat!(
                    "../../../frontends/shared-assets/essentials/", $file, ".glslp"
                ))),)+
                _ => None,
            }
        }
    };
}

assets!(
    "Arcade Pop",
    "Cel Shade",
    "Cinematic",
    "Comic Ink",
    "Gizmondo LCD",
    "Golden Hour",
    "Grand Tour",
    "Miniature",
    "Neon Pulse",
    "NextGen",
    "Pure HD",
    "Relief and Light",
    "Cel Shade Depth",
    "Grand Tour Depth",
    "Miniature Depth",
    "NextGen Depth",
);

pub fn contains(name: &str) -> bool {
    descriptor(name).is_some()
}

pub fn label(name: &str) -> &str {
    name.strip_prefix('@')
        .and_then(|n| n.strip_suffix(".glslp"))
        .unwrap_or(name)
}

pub(crate) fn load(name: &str) -> Result<(Preset, Vec<Vec<u8>>), String> {
    let preset = Preset::parse(descriptor(name).ok_or("Unknown built-in preset")?)?;
    let mut sources = Vec::new();
    for pass in &preset.passes {
        let bytes: &[u8] = match pass.source.as_str() {
            "Depth.glsl" => {
                include_bytes!("../../../frontends/shared-assets/essentials/Depth.glsl")
            }
            "Detail.glsl" => {
                include_bytes!("../../../frontends/shared-assets/essentials/Detail.glsl")
            }
            "Ink.glsl" => include_bytes!("../../../frontends/shared-assets/essentials/Ink.glsl"),
            "Lens.glsl" => include_bytes!("../../../frontends/shared-assets/essentials/Lens.glsl"),
            "Neon.glsl" => include_bytes!("../../../frontends/shared-assets/essentials/Neon.glsl"),
            "Panel.glsl" => {
                include_bytes!("../../../frontends/shared-assets/essentials/Panel.glsl")
            }
            "ReliefLight.glsl" => {
                include_bytes!("../../../frontends/shared-assets/essentials/ReliefLight.glsl")
            }
            "Tilt.glsl" => include_bytes!("../../../frontends/shared-assets/essentials/Tilt.glsl"),
            _ => return Err(format!("Missing built-in source {}", pass.source)),
        };
        sources.push(bytes.to_vec());
    }
    Ok((preset.build(&sources)?, sources))
}
