//! One session-local display effect. File access never needs a GL context.
use eframe::glow::{self, HasContext};
use std::{
    io::Read,
    path::{Path, PathBuf},
};

const LIMIT: usize = 16 * 1024;

pub(super) fn read_file(path: &Path) -> Result<Vec<u8>, String> {
    if !path.is_file()
        || !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("glsl"))
    {
        return Err("Choose a PocketHLE .glsl file".into());
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(LIMIT as u64 + 1).read_to_end(&mut bytes))
        .map_err(|e| format!("Cannot read shader: {e}"))?;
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

#[derive(Default)]
pub struct ExternalShader {
    pending: Option<(PathBuf, String)>,
    loaded: Option<PathBuf>,
    retired: Option<glow::Program>,
    program: Option<glow::Program>,
    enabled: bool,
    notice: Option<String>,
}

impl ExternalShader {
    pub fn request(&mut self, path: &Path) {
        match read_file(path).and_then(|bytes| validate(&bytes)) {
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
        let was_enabled = self.enabled;
        self.loaded = None;
        self.enabled = false;
        self.retired = self.program.take();
        self.notice = None;
        was_enabled
    }

    pub fn collect(&mut self, gl: &glow::Context) {
        if let Some(old) = self.retired.take() {
            unsafe { gl.delete_program(old) };
        }
    }

    pub fn take_notice(&mut self) -> Option<String> {
        self.notice.take()
    }

    pub fn toggle(&mut self) -> bool {
        self.enabled = self.program.is_some() && !self.enabled;
        self.notice = Some(
            match (self.program.is_some(), self.enabled) {
                (false, _) => "Load a shader with Ctrl+F9",
                (_, true) => "Shader on",
                _ => "Shader off",
            }
            .into(),
        );
        self.enabled
    }

    pub fn disable(&mut self) {
        self.enabled = false;
        self.pending = None;
    }

    pub fn prepare(&mut self, gl: &glow::Context, base: &str) -> Option<glow::Program> {
        self.collect(gl);
        if let Some((path, source)) = self.pending.take() {
            let fragment = format!("#define POCKET_EXTERNAL 1\n{base}\n#line 1\n{source}\n");
            match crate::display_program::link(gl, &fragment) {
                Ok(program) => {
                    self.release(gl);
                    self.loaded = Some(path);
                    self.program = Some(program);
                    self.enabled = true;
                    self.notice = Some("Shader loaded · Ctrl+Shift+F9 to toggle".into());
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
        self.program.filter(|_| self.enabled)
    }

    pub fn release(&mut self, gl: &glow::Context) {
        self.collect(gl);
        self.loaded = None;
        if let Some(old) = self.program.take() {
            unsafe { gl.delete_program(old) };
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
        assert!(validate(&read_file(&file).unwrap()).is_err());
    }
}
