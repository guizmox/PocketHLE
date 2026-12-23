//! Portable subset of Libretro's combined GLSL format. No filesystem or GL access.
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_PASSES: usize = 4;
pub const MAX_SOURCE: usize = 65536;
pub const MAX_DESCRIPTOR: usize = 16384;
pub type Values = BTreeMap<String, serde_json::Number>;

#[derive(Debug, Serialize)]
pub struct Pass {
    pub source: String,
    pub linear: bool,
    /// Each axis uses either viewport pixels or pixels from the preceding pass.
    pub viewport: [bool; 2],
    pub scale: u32,
    pub code: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Parameter {
    pub id: String,
    pub label: String,
    pub default: f32,
    pub min: f32,
    pub max: f32,
    pub step: f32,
}

impl Parameter {
    pub fn value(&self, values: &Values) -> f32 {
        values
            .get(&self.id)
            .and_then(|n| n.as_f64())
            .map(|n| n as f32)
            .filter(|v| (self.min..=self.max).contains(v))
            .unwrap_or(self.default)
    }
}

#[derive(Debug, Serialize)]
pub struct Preset {
    pub passes: Vec<Pass>,
    pub parameters: Vec<Parameter>,
    #[serde(skip)]
    settings: BTreeMap<String, String>,
}

fn identifier(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && !s.as_bytes()[0].is_ascii_digit()
        && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

fn number(s: &str) -> Result<f32, String> {
    s.parse::<f32>()
        .ok()
        .filter(|v| v.is_finite())
        .ok_or_else(|| format!("Invalid shader number: {s}"))
}

fn parameter(line: &str) -> Result<Parameter, String> {
    let error = "Invalid #pragma parameter";
    let (id, rest) = line.split_once('"').ok_or(error)?;
    let id = id.trim();
    // Values are also written as top-level keys when a preset is copied.
    // Do not let a slider change pass structure or disappear on re-import.
    let key = id.trim_end_matches(|c: char| c.is_ascii_digit());
    if id.starts_with("shader")
        || matches!(id, "parameters" | "feedback_pass")
        || (key != id
            && matches!(
                key,
                "filter_linear"
                    | "wrap_mode"
                    | "mipmap_input"
                    | "scale"
                    | "scale_x"
                    | "scale_y"
                    | "scale_type"
                    | "scale_type_x"
                    | "scale_type_y"
            ))
    {
        return Err(format!("Reserved preset key: {id}"));
    }
    // A slider uploads a float. It must never alias a sampler, vector or frame input.
    if matches!(
        id,
        "Texture"
            | "u_windowDepth"
            | "OrigInputSize"
            | "OrigTextureSize"
            | "InputSize"
            | "TextureSize"
            | "OutputSize"
            | "u_origin"
            | "u_dx"
            | "u_dy"
            | "FrameDirection"
            | "FrameCount"
    ) {
        return Err(format!("Reserved shader parameter: {id}"));
    }
    let (label, values) = rest.split_once('"').ok_or(error)?;
    let args = values
        .split("//")
        .next()
        .unwrap_or("")
        .split_whitespace()
        .map(number)
        .collect::<Result<Vec<_>, _>>()?;
    if !identifier(id) || label.len() > 128 || !(3..=4).contains(&args.len()) {
        return Err(error.into());
    }
    let (default, min, max) = (args[0], args[1], args[2]);
    let step = args.get(3).copied().unwrap_or((max - min) / 100.);
    let steps = (max - min) / step;
    if !(min..=max).contains(&default) || step <= 0. || !(1.0..=100000.0).contains(&steps) {
        return Err(format!("Invalid range for {id}"));
    }
    Ok(Parameter {
        id: id.into(),
        label: label.into(),
        default,
        min,
        max,
        step,
    })
}

pub fn copy_name(name: &str, index: usize) -> String {
    // Keep existing one-pass installations readable.
    if index == 0 {
        format!("{name}.glsl")
    } else {
        format!("{name}.{index}.glsl")
    }
}

/// Make the private pass copies visible to file pickers after extraction.
pub fn export_zip(name: &str, data: &[u8], sources: &[Vec<u8>]) -> Result<Vec<u8>, String> {
    use std::io::{Cursor, Write};
    if name.contains(['/', '\\', ':']) || matches!(name, "" | "." | "..") {
        return Err("Invalid filename".into());
    }
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    if name.to_ascii_lowercase().ends_with(".glslp") {
        Preset::parse(data)?
            .build(sources)?
            .write_zip(&mut zip, name, sources)?;
    } else {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .map_err(|e| e.to_string())?;
        zip.write_all(data).map_err(|e| e.to_string())?;
    }
    zip.finish()
        .map(|z| z.into_inner())
        .map_err(|e| e.to_string())
}

impl Preset {
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > MAX_DESCRIPTOR {
            return Err("Preset exceeds 16 KiB".into());
        }
        let text = std::str::from_utf8(bytes).map_err(|_| "Expected UTF-8 preset")?;
        let mut settings = BTreeMap::new();
        for line in text.trim_start_matches('\u{feff}').lines().map(str::trim) {
            if line.is_empty() || line.starts_with("//") {
                continue;
            }
            if let Some(comment) = line.strip_prefix('#') {
                if comment.trim_start().starts_with("reference") {
                    return Err("Unsupported preset reference".into());
                }
                continue;
            }
            let (key, value) = line.split_once('=').ok_or("Invalid preset line")?;
            let key = key.trim();
            let value = value.trim();
            let value = value
                .strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .unwrap_or(value);
            if !identifier(key) || settings.insert(key.to_owned(), value.to_owned()).is_some() {
                return Err(format!("Invalid or duplicate preset key: {key}"));
            }
        }
        let count = settings
            .remove("shaders")
            .and_then(|v| v.parse::<usize>().ok())
            .ok_or("Missing or invalid pass count (shaders). Choose a Libretro .glslp preset.")?;
        if !(1..=MAX_PASSES).contains(&count) {
            return Err(format!(
                "Preset requests {count} passes. PocketHLE-Reborn supports 1 to {MAX_PASSES}."
            ));
        }
        let mut passes = Vec::new();
        let mut at_viewport = [false; 2];
        for i in 0..count {
            let source = settings
                .remove(&format!("shader{i}"))
                .ok_or_else(|| format!("Missing shader{i}"))?;
            if source.len() > 240
                || !source.to_ascii_lowercase().ends_with(".glsl")
                || source.split('/').any(|part| {
                    part.is_empty()
                        || part.ends_with([' ', '.'])
                        || !part
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b" ._-".contains(&b))
                })
            {
                return Err(format!("Unsupported shader{i} path. Use a relative .glsl path inside the preset folder, without ../ or backslashes."));
            }
            let linear = match settings.remove(&format!("filter_linear{i}")).as_deref() {
                Some("false") => false,
                None | Some("true") => true,
                _ => return Err(format!("Invalid filter_linear{i}")),
            };
            let last = i + 1 == count;
            for (key, expected) in [("wrap_mode", "clamp_to_edge"), ("mipmap_input", "false")] {
                if settings
                    .remove(&format!("{key}{i}"))
                    .is_some_and(|s| s != expected)
                {
                    return Err(format!(
                        "Unsupported {key}{i}. Only {expected} is supported."
                    ));
                }
            }
            // The renderer has one scale factor per pass. Accept the equivalent
            // two-axis spelling only when both factors agree.
            let mut factor = |key: &str| {
                settings
                    .remove(&format!("{key}{i}"))
                    .as_deref()
                    .map(number)
                    .transpose()
            };
            let scale = match (factor("scale")?, factor("scale_x")?, factor("scale_y")?) {
                (None, None, None) => 1.,
                (Some(s), None, None) => s,
                (None, Some(x), Some(y)) if x == y => x,
                _ => {
                    return Err(format!(
                        "Use scale{i} or matching scale_x{i} and scale_y{i}."
                    ))
                }
            };
            if !(1.0..=4.0).contains(&scale) || scale.fract() != 0. || (last && scale != 1.) {
                return Err(if last {
                    "Final pass scale must be 1.".into()
                } else {
                    format!("Unsupported scale{i}. Use an integer from 1 to 4.")
                });
            }
            let common = settings.remove(&format!("scale_type{i}"));
            let mut viewport = [false; 2];
            for (axis, key) in ["x", "y"].into_iter().enumerate() {
                let specific = settings.remove(&format!("scale_type_{key}{i}"));
                if specific.is_some() && common.is_some() {
                    return Err(format!("Conflicting scale_type{i}"));
                }
                viewport[axis] = match specific.as_deref().or(common.as_deref()) {
                    Some("viewport") => true,
                    Some("source") => false,
                    None => last,
                    _ => return Err(format!("Unsupported scale_type{i}")),
                };
                at_viewport[axis] = scale == 1. && (viewport[axis] || at_viewport[axis]);
            }
            // A final source-sized pass can draw directly only if its input is already viewport-sized.
            if last && at_viewport != [true; 2] {
                return Err("Final pass must match the viewport".into());
            }
            passes.push(Pass {
                source,
                linear,
                viewport,
                scale: scale as u32,
                code: String::new(),
            });
        }
        // Remaining numeric fields must match declared parameters when sources arrive.
        for (k, v) in &settings {
            if k == "parameters" {
                continue;
            }
            if k.starts_with("shader") || k == "feedback_pass" || number(v).is_err() {
                return Err(format!("Unsupported preset option: {k}"));
            }
        }
        Ok(Self {
            passes,
            settings,
            parameters: Vec::new(),
        })
    }

    pub fn build(mut self, sources: &[Vec<u8>]) -> Result<Self, String> {
        if sources.len() != self.passes.len() {
            return Err("Incomplete preset".into());
        }
        for (pass, bytes) in self.passes.iter_mut().zip(sources) {
            let source = code(bytes).map_err(|e| format!("{}: {e}", pass.source))?;
            pass.code = String::with_capacity(source.len());
            for line in source.split_inclusive('\n') {
                let Some(rest) = line
                    .trim_start()
                    .strip_prefix('#')
                    .and_then(|s| s.trim_start().strip_prefix("pragma"))
                    .and_then(|s| s.trim_start().strip_prefix("parameter"))
                    .and_then(|s| s.strip_prefix(char::is_whitespace))
                else {
                    pass.code.push_str(line);
                    continue;
                };
                // Quoted labels are UI metadata. Some GLES drivers reject them even
                // in pragmas. Keep the line number for compiler diagnostics.
                pass.code.push('\n');
                let param = parameter(rest)?;
                if let Some(old) = self.parameters.iter().find(|p| p.id == param.id) {
                    if old != &param {
                        return Err(format!("Conflicting parameter {}", param.id));
                    }
                } else {
                    if self.parameters.len() >= 32 {
                        return Err("More than 32 shader parameters".into());
                    }
                    self.parameters.push(param);
                }
            }
        }
        if let Some(list) = self.settings.remove("parameters") {
            let mut seen = BTreeSet::new();
            for id in list.split(';').map(str::trim).filter(|id| !id.is_empty()) {
                if !seen.insert(id) || !self.parameters.iter().any(|p| p.id == id) {
                    return Err(format!("Invalid parameter {id}"));
                }
            }
        }
        for (id, value) in &self.settings {
            let param = self
                .parameters
                .iter_mut()
                .find(|p| p.id == *id)
                .ok_or_else(|| format!("Unknown parameter {id}"))?;
            let v = number(value)?;
            if !(param.min..=param.max).contains(&v) {
                return Err(format!("Out of range: {id}"));
            }
            param.default = v;
        }
        Ok(self)
    }

    /// Bake the effective slider values into a new descriptor, keeping the pass sources intact.
    pub fn with_values(mut self, values: &Values) -> Self {
        for p in &mut self.parameters {
            p.default = p.value(values);
            self.settings.insert(p.id.clone(), p.default.to_string());
        }
        self
    }

    /// Write the same portable layout for standalone presets and complete packs.
    pub fn write_zip<W: std::io::Write + std::io::Seek>(
        &self,
        zip: &mut zip::ZipWriter<W>,
        name: &str,
        sources: &[Vec<u8>],
    ) -> Result<(), String> {
        use std::io::Write;
        if sources.len() != self.passes.len() || name.contains(['/', '\\', ':']) {
            return Err("Invalid preset export".into());
        }
        let mut add = |path: &str, bytes: &[u8]| -> Result<(), String> {
            zip.start_file(path, zip::write::SimpleFileOptions::default())
                .map_err(|e| e.to_string())?;
            zip.write_all(bytes).map_err(|e| e.to_string())
        };
        let descriptor = self.descriptor(name)?.replace("\".sources/", "\"sources/");
        add(name, descriptor.as_bytes())?;
        for (i, source) in sources.iter().enumerate() {
            add(&format!("sources/{}", copy_name(name, i)), source)?;
        }
        Ok(())
    }

    pub fn descriptor(&self, name: &str) -> Result<String, String> {
        let mut text = format!("shaders = {}\n", self.passes.len());
        for (i, p) in self.passes.iter().enumerate() {
            text.push_str(&format!(
                "shader{i} = \".sources/{}\"\nfilter_linear{i} = {}\n",
                copy_name(name, i),
                p.linear
            ));
            if i + 1 < self.passes.len() {
                for (axis, key) in ["x", "y"].into_iter().enumerate() {
                    if p.viewport[axis] {
                        text.push_str(&format!("scale_type_{key}{i} = viewport\n"));
                    }
                }
                text.push_str(&format!("scale{i} = {}\n", p.scale));
            }
        }
        for (key, value) in &self.settings {
            text.push_str(&format!("{key} = {value}\n"));
        }
        if text.len() > MAX_DESCRIPTOR {
            return Err("Installed descriptor exceeds 16 KiB".into());
        }
        Ok(text)
    }
}
// Older packs contain non-UTF-8 comment bytes. Preserve the original file on disk.
fn code(bytes: &[u8]) -> Result<String, String> {
    if bytes.len() > MAX_SOURCE {
        return Err("Pass exceeds 64 KiB".into());
    }
    let decoded = String::from_utf8_lossy(bytes);
    let s = decoded.trim_start_matches('\u{feff}');
    // The host supplies its own GLSL version for both stages.
    let s = match s.split_once('\n') {
        Some((line, body))
            if matches!(
                line.trim_end(),
                "#version 110" | "#version 120" | "#version 130" | "#version 140"
            ) =>
        {
            body
        }
        _ => s,
    };
    if s.lines().any(|line| {
        line.trim_start().starts_with('#') && line.split("//").next().unwrap_or("").contains("##")
    }) {
        return Err("GLSL token pasting (##) is unsupported on GLES".into());
    }
    if s.contains('\0')
        || !s.contains("VERTEX")
        || !s.contains("FRAGMENT")
        || !s.contains("COMPAT_ATTRIBUTE vec4 VertexCoord;")
        || !s.contains("COMPAT_ATTRIBUTE vec4 TexCoord;")
        || s.lines()
            .filter_map(|l| l.trim_start().strip_prefix('#'))
            .any(|d| {
                ["include", "extension", "version"]
                    .iter()
                    .any(|key| d.trim_start().starts_with(key))
            })
    {
        return Err(
            "Use combined Libretro GLSL with VertexCoord and TexCoord, no includes or extensions, and only a leading #version 110, 120, 130 or 140 if needed.".into(),
        );
    }
    Ok(s.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    const COPY: &[u8] = include_bytes!("../../../examples/shaders/Retro/shaders/Copy.glsl");
    const PRESET: &[u8] = include_bytes!("../../../examples/shaders/Retro/DetailColor.glslp");

    #[test]
    fn exported_passes_are_visible_and_reimportable() {
        use std::io::{Cursor, Read};
        let sources = vec![COPY.to_vec(), COPY.to_vec()];
        let data = b"shaders=2\nshader0=A.glsl\nshader1=A.glsl";
        let bytes = export_zip("Test.glslp", data, &sources).unwrap();
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        let mut descriptor = Vec::new();
        archive
            .by_name("Test.glslp")
            .unwrap()
            .read_to_end(&mut descriptor)
            .unwrap();
        let preset = Preset::parse(&descriptor).unwrap();
        let mut copied = Vec::new();
        for pass in &preset.passes {
            assert!(pass.source.starts_with("sources/"));
            let mut source = Vec::new();
            archive
                .by_name(&pass.source)
                .unwrap()
                .read_to_end(&mut source)
                .unwrap();
            copied.push(source);
        }
        assert_eq!(copied, sources);
        assert!(preset.build(&copied).is_ok());
        assert!(export_zip("../test.glsl", COPY, &[]).is_err());
    }

    #[test]
    fn installed_preset_preserves_parameters_and_paths() {
        let passes = vec![
            include_bytes!("../../../examples/shaders/Retro/shaders/DetailPass.glsl").to_vec(),
            include_bytes!("../../../examples/shaders/Retro/shaders/ColorPass.glsl").to_vec(),
        ];
        let preset = Preset::parse(PRESET).unwrap().build(&passes).unwrap();
        let text = preset.descriptor("A.glslp").unwrap();
        let copy = Preset::parse(text.as_bytes())
            .unwrap()
            .build(&passes)
            .unwrap();
        assert_eq!(copy.passes[0].source, ".sources/A.glslp.glsl");
        assert_eq!(copy.passes[1].source, ".sources/A.glslp.1.glsl");
        assert_eq!(copy.parameters, preset.parameters);
        let detail = &copy.parameters[0];
        assert_eq!(detail.default, 0.3);
        assert_eq!(
            detail.value(&Values::from([("DETAIL".into(), 2.into())])),
            0.3
        );
        assert_eq!(
            detail.value(&Values::from([("DETAIL".into(), 0.into())])),
            0.
        );
    }

    #[test]
    fn scales_round_trip_and_non_portable_macros_are_rejected() {
        let config = "shaders=2\nshader0=x.glsl\nshader1=y.glsl\n";
        for (extra, axes) in [
            ("scale_type_x0=viewport", [true, false]),
            ("scale_type0=viewport\nscale_type1=source", [true, true]),
        ] {
            let preset = Preset::parse(format!("{config}{extra}").as_bytes()).unwrap();
            let descriptor = preset.descriptor("Demo.glslp").unwrap();
            assert_eq!(
                Preset::parse(descriptor.as_bytes()).unwrap().passes[0].viewport,
                axes
            );
        }
        for invalid in [
            "scale_type0=source\nscale_type_x0=viewport",
            "scale_type_x0=viewport\nscale_type1=source",
            "scale0=1.5",
            "scale0=5",
            "scale1=2",
        ] {
            assert!(Preset::parse(format!("{config}{invalid}").as_bytes()).is_err());
        }
        let unsupported = [b"#define join(arg) name##arg\n".as_slice(), COPY].concat();
        assert!(code(&unsupported).unwrap_err().contains("##"));
    }

    #[test]
    fn only_known_leading_glsl_versions_are_removed() {
        for version in [110, 120, 130, 140] {
            let input = [format!("#version {version}\r\n").as_bytes(), COPY].concat();
            assert_eq!(code(&input).unwrap(), code(COPY).unwrap());
        }
        for header in [
            "#version 430",
            "#version 300 es",
            "#version 110\n#version 120",
            "#version 120\n#include x",
        ] {
            assert!(code(&[header.as_bytes(), b"\n", COPY].concat()).is_err());
        }
    }

    #[test]
    fn matching_axis_scales_use_the_existing_pass_scale() {
        let parse = |scale: &str| {
            Preset::parse(format!("shaders=2\nshader0=a.glsl\nshader1=b.glsl\n{scale}").as_bytes())
        };
        let preset = parse("scale_x0=2\nscale_y0=2.0\nscale_x1=1\nscale_y1=1").unwrap();
        assert_eq!(preset.passes[0].scale, 2);
        for bad in [
            "scale_x0=2",
            "scale_x0=2\nscale_y0=3",
            "scale_x0=2\nscale_y0=2\nscale0=2",
            "scale_x1=2\nscale_y1=2",
        ] {
            assert!(parse(bad).is_err());
        }
    }

    #[test]
    fn invalid_or_incomplete_presets_never_reach_gl() {
        for value in [
            "../a.glsl",
            "/file.glsl",
            "C:/file.glsl",
            "dir\\file.glsl",
            "a.png",
            "a//b.glsl",
            "a/./b.glsl",
            "a/.. /b.glsl",
        ] {
            assert!(Preset::parse(format!("shaders=1\nshader0={value}").as_bytes()).is_err());
        }
        let good = "shaders = \"1\"\r\nshader0 = shaders/a.glsl\n";
        for extra in [
            "shaders=2",
            "shader1=b.glsl",
            "filter_linear0=on",
            "textures=LUT",
            "scale_type0=source",
            "feedback_pass=0",
            "#reference other.glslp",
            "parameters=brightness",
            "GAMMA=nan",
            "gain=0.2",
        ] {
            assert!(
                Preset::parse(format!("{good}{extra}").as_bytes())
                    .and_then(|p| p.build(&[COPY.to_vec()]))
                    .is_err(),
                "{extra}"
            );
        }
        assert!(Preset::parse(PRESET)
            .unwrap()
            .build(&[COPY.to_vec()])
            .is_err());
        assert!(Preset::parse(b"shaders=5")
            .unwrap_err()
            .contains("5 passes"));
        assert!(Preset::parse(&vec![0; MAX_DESCRIPTOR + 1]).is_err());
        assert!(Preset::parse(good.as_bytes())
            .unwrap()
            .build(&[vec![0; MAX_SOURCE + 1]])
            .is_err());
    }

    #[test]
    fn sliders_cannot_become_descriptor_keys() {
        for id in [
            "scale0",
            "shaders",
            "shader1",
            "parameters",
            "scale_type_x2",
            "filter_linear0",
            "wrap_mode3",
            "feedback_pass",
            "mipmap_input0",
        ] {
            assert!(
                parameter(&format!(r#"{id} "Control" 0.5 0 1 0.1"#)).is_err(),
                "{id}"
            );
        }
        assert!(parameter(r#"scale "Scale" 0.5 0 1 0.1"#).is_ok());
    }

    #[test]
    fn sliders_cannot_overwrite_renderer_uniforms() {
        for name in [
            "Texture",
            "u_windowDepth",
            "InputSize",
            "FrameDirection",
            "FrameCount",
            "u_dx",
        ] {
            assert!(
                parameter(&format!(r#"{name} "Gain" 1 0 2"#)).is_err(),
                "{name}"
            );
        }
    }

    #[test]
    fn parameter_labels_stay_out_of_driver_source() {
        let header = b"#pragma parameter GAIN \"Gain\" 0.5 0 1 0.1\r\n#pragma optimize(on)\n";
        let source = [header.as_slice(), COPY].concat();
        let preset = Preset::parse(b"shaders=1\nshader0=A.glsl\nGAIN=0.8")
            .unwrap()
            .build(&[source])
            .unwrap();
        assert_eq!(preset.parameters[0].label, "Gain");
        assert_eq!(preset.parameters[0].default, 0.8);
        assert_eq!(
            preset.passes[0].code.as_bytes(),
            [b"\n#pragma optimize(on)\n".as_slice(), COPY].concat()
        );
    }

    #[test]
    fn parameters_have_finite_bounds_and_consistent_definitions() {
        for args in [
            "NaN 0 1",
            "1 0 inf",
            "1 2 3",
            "0 0 1 0",
            "0 0 1 -1",
            "1 1 1",
            "1 0 1 1e-10",
        ] {
            assert!(parameter(&format!("GAIN \"Gain\" {args}")).is_err());
        }
        let source = |v: &str| {
            [
                format!("#pragma parameter GAIN \"Gain\" {v} 0 1 0.1\n").as_bytes(),
                COPY,
            ]
            .concat()
        };
        for (extra, other) in [
            ("GAIN=2", "0.1"),
            ("", "0.2"),
            ("parameters=GAIN;GAIN", "0.1"),
        ] {
            let text = format!("shaders=2\nshader0=a.glsl\nshader1=b.glsl\n{extra}");
            assert!(Preset::parse(text.as_bytes())
                .unwrap()
                .build(&[source("0.1"), source(other)])
                .is_err());
        }
    }
}
