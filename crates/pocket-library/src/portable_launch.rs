//! Extract literal WinCE arguments only. No batch interpreter, file expansion
//! or external process is involved.
use std::{fs, io::Read, path::Path};

pub(super) fn arguments(extracted: &Path, exe: &Path) -> Option<String> {
    // Never read defaults from a linked directory outside the extraction.
    let parent = exe.parent()?.canonicalize().ok()?;
    if !parent.starts_with(extracted.canonicalize().ok()?) {
        return None;
    }
    let path = parent.join("run.bat");
    let info = fs::symlink_metadata(&path).ok()?;
    if !info.is_file() || info.len() > 4096 {
        return None;
    }
    let mut text = String::new();
    fs::File::open(path)
        .ok()?
        .take(4097)
        .read_to_string(&mut text)
        .ok()?;
    if text.len() > 4096 {
        return None;
    }
    parse(exe.file_name()?.to_str()?, &text).map(str::to_owned)
}

fn parse<'a>(exe: &str, text: &'a str) -> Option<&'a str> {
    let line = text.trim_start_matches('\u{feff}').trim();
    if line
        .chars()
        .any(|c| c.is_control() || "&|<>^%!()".contains(c))
    {
        return None;
    }
    let (name, args) = if let Some(rest) = line.strip_prefix('"') {
        let (name, tail) = rest.split_once('"')?;
        (name, tail.strip_prefix(' ')?)
    } else {
        line.split_once(' ')?
    };
    let args = args.trim();
    (exe.eq_ignore_ascii_case(name)
        && !args.is_empty()
        && args.matches('"').count().is_multiple_of(2))
    .then_some(args)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn portable_arguments_only_accept_the_selected_program() {
        assert_eq!(
            parse("App.exe", "app.EXE -L . -hda linux.img\r\n"),
            Some("-L . -hda linux.img")
        );
        assert_eq!(
            parse("my app.exe", r#""my app.exe" "my file""#),
            Some(r#""my file""#)
        );
        for line in [
            "other.exe -L .",
            "app.exe",
            "app.exe a & b",
            "app.exe %TEMP%",
            "app.exe -a\nother.exe",
            "app.exe > file",
        ] {
            assert!(parse("app.exe", line).is_none());
        }
    }
}
