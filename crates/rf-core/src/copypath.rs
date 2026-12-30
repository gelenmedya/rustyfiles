//! The text "Copy path" puts on the clipboard (issue 8047): the path with the separator chosen in Settings.

/// Writes a path as text for the clipboard. `separator`: `None` keeps the path's own separators; `Some('/')` or `Some('\\')`
/// replaces the other kind, so a Windows path can be copied for Git Bash and similar tools.
pub fn text(path: &std::path::Path, separator: Option<char>) -> String {
    let text = path.display().to_string();
    let Some(separator) = separator else { return text };
    match separator {
        '/' => text.replace('\\', "/"),
        '\\' => text.replace('/', "\\"),
        _ => text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn the_system_default_keeps_the_path_as_it_is() {
        assert_eq!(text(Path::new(r"C:\Projects\myapp\src\main.rs"), None), r"C:\Projects\myapp\src\main.rs");
    }

    #[test]
    fn a_forward_slash_replaces_the_backslashes_of_a_file_and_of_a_folder() {
        assert_eq!(text(Path::new(r"D:\Projects\myapp\src\main.rs"), Some('/')), "D:/Projects/myapp/src/main.rs");
        assert_eq!(text(Path::new(r"D:\Projects\myapp"), Some('/')), "D:/Projects/myapp");
        assert_eq!(text(Path::new(r"C:\"), Some('/')), "C:/");
        assert_eq!(text(Path::new(r"\\server\share\file.txt"), Some('/')), "//server/share/file.txt");
    }

    #[test]
    fn a_backslash_replaces_the_forward_slashes() {
        assert_eq!(text(Path::new("/home/me/project/main.rs"), Some('\\')), r"\home\me\project\main.rs");
    }
}
