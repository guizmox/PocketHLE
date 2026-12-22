//! One session-local display effect. File access never needs a GL context.
use crate::libretro::Chain;
use eframe::glow::{self, HasContext};
use pocket_library::shader_preset::{Preset, Values, MAX_SOURCE};
use std::{
    io::Read,
    path::{Path, PathBuf},
};

const LIMIT: usize = 16 * 1024;

pub(super) fn valid_name(name: &str) -> bool {
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return false;
    };
    (ext.eq_ignore_ascii_case("glsl") || ext.eq_ignore_ascii_case("glslp"))
        && (1..=64).contains(&stem.len())
        && !stem.starts_with(' ')
        && stem
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b' ' | b'_' | b'-'))
}

pub(super) fn read_file(path: &Path) -> Result<Vec<u8>, String> {
    read_bounded(path, LIMIT)
}

pub(super) fn read_bounded(path: &Path, limit: usize) -> Result<Vec<u8>, String> {
    if !path.is_file() || path.is_symlink() {
        return Err("Shader file unavailable".into());
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(limit as u64 + 1).read_to_end(&mut bytes))
        .map_err(|e| format!("Cannot read shader: {e}"))?;
    if bytes.len() > limit {
        return Err(format!("Shader file exceeds {} KiB", limit / 1024));
    }
    Ok(bytes)
}

// A bounded input format, not a sandbox for untrusted GPU code.
pub(super) fn validate(bytes: &[u8]) -> Result<String, String> {
    if bytes.len() > LIMIT {
        return Err("Shader exceeds 16 KiB".into());
    }
    let source = std::str::from_utf8(bytes).map_err(|_| "Expected UTF-8 shader text")?;
    let code = source
        .trim_start_matches('\u{feff}')
        .lines()
        .map(|line| line.split("//").next().unwrap_or(""))
        .collect::<Vec<_>>()
        .join("\n");
    let invalid = "Expected one PocketHLE pocketEffect function";
    let (header, body) = code.split_once('{').ok_or(invalid)?;
    let body = body.trim_end().strip_suffix('}').ok_or(invalid)?;
    if !code.is_ascii()
        || code.contains(['#', '\\', '\0', '[', ']'])
        || code.contains("/*")
        || body.contains(['{', '}'])
        || !header.contains("pocketEffect")
        || header.contains(';')
        || code
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .any(|token| {
                matches!(
                    token,
                    "for" | "while" | "do" | "discard" | "uniform" | "gl_FragDepth" | "out_color"
                )
            })
    {
        return Err(invalid.into());
    }
    Ok(code)
}

pub(super) fn read_preset(path: &Path, bytes: &[u8]) -> Result<(Preset, Vec<Vec<u8>>), String> {
    let preset = Preset::parse(bytes)?;
    let parent = path.parent().ok_or("Missing preset directory")?;
    let mut originals = Vec::new();
    for pass in &preset.passes {
        let mut file = parent.to_owned();
        for part in pass.source.split('/') {
            file.push(part);
            if file.is_symlink() {
                return Err("Linked shader paths are unsupported".into());
            }
        }
        originals.push(read_bounded(&file, MAX_SOURCE)?);
    }
    Ok((preset.build(&originals)?, originals))
}

enum Source {
    Effect(String),
    Preset(Preset, Values),
}

enum Program {
    Effect(glow::Program, Option<glow::UniformLocation>),
    Preset(Chain),
}

impl Program {
    fn release(self, gl: &glow::Context) {
        match self {
            Self::Effect(p, _) => unsafe { gl.delete_program(p) },
            Self::Preset(chain) => chain.release(gl),
        }
    }
}

impl Source {
    fn load(path: &Path, values: &Values) -> Result<Self, String> {
        let bytes = read_file(path)?;
        if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("glslp"))
        {
            Ok(Self::Preset(read_preset(path, &bytes)?.0, values.clone()))
        } else {
            validate(&bytes).map(Self::Effect)
        }
    }
    fn link(
        self,
        gl: &glow::Context,
        base: &str,
        size: [u32; 2],
        rotated: bool,
    ) -> Result<Program, String> {
        match self {
            Self::Effect(code) => crate::display_program::link(
                gl,
                &format!("#define POCKET_EXTERNAL 1\n{base}\n#line 1\n{code}\n"),
            )
            .map(|p| Program::Effect(p, unsafe { gl.get_uniform_location(p, "u_windowDepth") })),
            Self::Preset(preset, values) => {
                Chain::new(gl, preset, &values, size, rotated).map(Program::Preset)
            }
        }
    }
}

#[derive(Default)]
pub struct ExternalShader {
    pending: Option<(PathBuf, Source)>,
    loaded: Option<PathBuf>,
    retired: Option<Program>,
    program: Option<Program>,
    notice: Option<String>,
}

impl ExternalShader {
    pub fn select(&mut self, root: &Path, name: &str, values: &Values) {
        let dir = root.join("shaders");
        if name.is_empty() {
            self.disable();
        } else if valid_name(name) && !dir.is_symlink() {
            let file = dir.join(name);
            if self.loaded.as_ref() == Some(&file) {
                if let Some(Program::Preset(chain)) = &mut self.program {
                    self.pending = None;
                    chain.set_values(values);
                    return;
                }
            }
            self.request(&file, values);
        } else {
            self.disable();
            self.notice = Some("Invalid shader selection".into());
        }
    }

    pub fn request(&mut self, path: &Path, values: &Values) {
        self.pending = None;
        match Source::load(path, values) {
            Ok(source) => self.pending = Some((path.to_owned(), source)),
            Err(error) => self.notice = Some(error),
        }
    }

    /// Settings may be shown without a current GL context.
    pub fn forget(&mut self, path: &Path) -> bool {
        if self.pending.as_ref().is_some_and(|(file, _)| file == path) {
            self.pending = None;
        }
        if self.loaded.as_deref() != Some(path) {
            return false;
        }
        self.retire();
        true
    }

    fn retire(&mut self) {
        self.loaded = None;
        if let Some(program) = self.program.take() {
            self.retired = Some(program);
        }
        self.notice = None;
    }

    pub fn collect(&mut self, gl: &glow::Context) {
        if let Some(old) = self.retired.take() {
            old.release(gl);
        }
    }

    pub fn take_notice(&mut self) -> Option<String> {
        self.notice.take()
    }

    pub fn disable(&mut self) {
        self.pending = None;
        self.retire();
    }

    pub fn prepare(
        &mut self,
        gl: &glow::Context,
        base: &str,
        size: [u32; 2],
        rotated: bool,
    ) -> Option<glow::Program> {
        self.collect(gl);
        if let Some((path, source)) = self.pending.take() {
            match source.link(gl, base, size, rotated) {
                Ok(program) => {
                    self.release(gl);
                    self.loaded = Some(path);
                    self.program = Some(program);
                    self.notice = Some("Shader loaded".into());
                }
                Err(error) => {
                    log::warn!("Shader rejected: {error}");
                    self.notice = Some(format!(
                        "Shader rejected: {}",
                        error.chars().take(120).collect::<String>()
                    ));
                }
            }
        }
        if let Some(Program::Preset(chain)) = &mut self.program {
            if let Err(error) = chain.resize(gl, size, rotated) {
                self.release(gl);
                self.notice = Some(format!("Shader disabled: {error}"));
            }
        }
        match self.program {
            Some(Program::Effect(p, _)) => Some(p),
            _ => None,
        }
    }

    pub fn needs_depth(&self) -> bool {
        self.depth_location().is_some() || self.chain().is_some_and(|c| c.needs_depth)
    }

    pub fn depth_location(&self) -> Option<&glow::UniformLocation> {
        match &self.program {
            Some(Program::Effect(_, location)) => location.as_ref(),
            _ => None,
        }
    }

    pub fn is_active(&self) -> bool {
        self.program.is_some()
    }

    pub fn chain(&self) -> Option<&Chain> {
        match &self.program {
            Some(Program::Preset(c)) => Some(c),
            _ => None,
        }
    }

    pub fn release(&mut self, gl: &glow::Context) {
        self.collect(gl);
        self.loaded = None;
        if let Some(old) = self.program.take() {
            old.release(gl);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_single_bounded_function_is_accepted() {
        let good = "vec3 pocketEffect(vec3 c, vec2 uv, vec2 stepSize) { return c; }";
        assert!(validate(format!("\u{feff}// color\r\n{good}").as_bytes()).is_ok());
        for input in [
            "",
            "void main() {}",
            "#include \"file\"",
            "uniform float x;",
            "vec3 pocketEffect() { while(true); }",
            "vec3 pocketEffect(){ discard; }",
            "vec3 pocketEffect(){ float v[3]; }",
            "vec3 pocketEffect(){ } void main(){ }",
        ] {
            assert!(validate(input.as_bytes()).is_err(), "{input}");
        }
        assert!(validate(&[0xff]).is_err());
        assert!(validate(&vec![b' '; LIMIT + 1]).is_err());
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sample.GLSL");
        std::fs::write(&file, good).unwrap();
        assert_eq!(read_file(&file).unwrap(), good.as_bytes());
        std::fs::write(&file, format!("{good}{}", " ".repeat(LIMIT))).unwrap();
        assert!(read_file(&file).is_err());
    }
}
