//! Member names shared by temporary CLI extraction and persistent library imports.
use std::path::PathBuf;

/// Interpret both separators and preserve the legacy lossy UTF-8 conversion.
/// Some mobile repackers store a C string with its terminator. Like Info-ZIP
/// and CPython, end the name at the first NUL.
/// Separator-only names yield an empty path. Callers decide whether to skip
/// an unusable entry or report an error for the whole archive.
pub fn relative_path(raw: &[u8]) -> Option<PathBuf> {
    let raw = raw.split(|byte| *byte == 0).next().unwrap_or_default();
    let name = String::from_utf8_lossy(raw);
    let mut path = PathBuf::new();
    for component in name.replace('\\', "/").split('/') {
        if component.is_empty() || component == "." {
            continue;
        }
        if component == ".." || component.contains(':') {
            return None;
        }
        path.push(component);
    }
    Some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_mixed_separators_and_dot_components() {
        let expected = PathBuf::from("Games").join("New Game").join("Play.EXE");
        for name in [r"/Games//./New Game\Play.EXE", r"Games\New Game\\Play.EXE"] {
            assert_eq!(relative_path(name.as_bytes()).as_ref(), Some(&expected));
        }
    }

    #[test]
    fn rejects_parent_and_colon_components_at_any_depth() {
        for name in ["..", r"a\..\b", "a/..", "C:/game.exe", "a/b:c"] {
            assert_eq!(relative_path(name.as_bytes()), None, "{name}");
        }
    }

    #[test]
    fn ends_the_name_at_a_c_string_terminator() {
        assert_eq!(relative_path(b"Game.cab\0"), Some("Game.cab".into()));
        assert_eq!(relative_path(b"a/b.exe\0/../x"), Some("a/b.exe".into()));
        assert_eq!(relative_path(b"\0"), Some(PathBuf::new()));
    }

    #[test]
    fn preserves_legacy_empty_and_non_utf8_names() {
        assert_eq!(relative_path(b""), Some(PathBuf::new()));
        assert_eq!(relative_path(br"./\\."), Some(PathBuf::new()));
        assert_eq!(relative_path(b"a\xff.exe"), Some("a\u{fffd}.exe".into()));
    }
}
