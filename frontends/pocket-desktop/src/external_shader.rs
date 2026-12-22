//! One session-local display effect. File access never needs a GL context.
use crate::{display_program::DisplayUniforms, libretro::Chain};
use eframe::glow::{self, HasContext};
use pocket_library::shader_preset::MAX_DESCRIPTOR as LIMIT;
use pocket_library::shader_preset::{Preset, Values, MAX_SOURCE};
use pocket_session::graphics_pack::{is_pack, valid_name};
use pocket_session::shader_archive::{read_bounded, read_installed, validate_effect as validate};
use std::path::{Path, PathBuf};

pub(super) fn read_file(path: &Path) -> Result<Vec<u8>, String> {
    let limit = if path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(is_pack)
    {
        pocket_core::winceapi::gles::pack::LIMIT
    } else {
        LIMIT
    };
    read_bounded(path, limit)
}

pub(super) fn read_import(path: &Path, bytes: &[u8]) -> Result<(Preset, Vec<Vec<u8>>), String> {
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
        if !file.exists() {
            return Err(format!(
                "Missing {}. Extract the full pack and keep its folders.",
                pass.source
            ));
        }
        originals
            .push(read_bounded(&file, MAX_SOURCE).map_err(|e| format!("{}: {e}", pass.source))?);
    }
    Ok((preset.build(&originals)?, originals))
}

enum Source {
    Effect(String),
    Preset(Preset, Values),
}

enum Program {
    Effect(glow::Program, DisplayUniforms),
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
        if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("glslp"))
        {
            Ok(Self::Preset(read_installed(path)?.0, values.clone()))
        } else {
            validate(&read_file(path)?).map(Self::Effect)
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
            .map(|p| Program::Effect(p, DisplayUniforms::new(gl, p))),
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
        if name.is_empty() || is_pack(name) {
            self.disable();
        } else if pocket_session::essentials::contains(name)
            || (valid_name(name) && !dir.is_symlink())
        {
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

    /// Cancelling a preview must not leave the preview as fallback if the
    /// saved selection is missing or fails to link.
    pub fn restore(&mut self, root: &Path, name: &str, values: &Values) {
        if self
            .loaded
            .as_ref()
            .is_some_and(|p| *p != root.join("shaders").join(name))
        {
            self.retire();
        }
        self.select(root, name, values);
    }

    pub fn selected(&self, name: &str) -> bool {
        self.pending
            .as_ref()
            .map(|(p, _)| p)
            .or(self.loaded.as_ref())
            .and_then(|p| p.file_name())
            .is_some_and(|file| file == name)
    }

    /// Slider events never read files or retry a rejected program.
    pub fn tune(&mut self, name: &str, values: &Values) {
        if self.selected(name) {
            if let Some((_, Source::Preset(_, pending))) = self.pending.as_mut() {
                pending.clone_from(values);
            } else if let Some(Program::Preset(chain)) = &mut self.program {
                chain.set_values(values);
            }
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
    pub fn forget(&mut self, path: &Path, saved_off: bool) -> bool {
        // The last working program can differ from the removed selection.
        if saved_off {
            let active = self.program.is_some();
            self.disable();
            return active;
        }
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

    pub fn prepare(&mut self, gl: &glow::Context, base: &str, size: [u32; 2], rotated: bool) {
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
    }

    pub fn effect(&self) -> Option<(glow::Program, &DisplayUniforms)> {
        match &self.program {
            Some(Program::Effect(p, locations)) => Some((*p, locations)),
            _ => None,
        }
    }

    pub fn needs_depth(&self) -> bool {
        self.depth_location().is_some()
            || matches!(&self.program, Some(Program::Preset(c)) if c.needs_depth)
    }

    pub fn depth_location(&self) -> Option<&glow::UniformLocation> {
        self.effect()?.1.depth.as_ref()
    }

    pub fn chain(&mut self) -> Option<&mut Chain> {
        match &mut self.program {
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
