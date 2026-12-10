//! Node-compatible lexical path normalization, independent of the host filesystem.

use std::path::PathBuf;

/// The external omp profile used by both the native shell and its Node main. Preserve an override verbatim,
/// including a relative path, and only consult the home folder when the override is absent or empty.
pub fn omp_agent_dir() -> PathBuf {
    agent_dir_from(std::env::var_os("PI_CODING_AGENT_DIR"), || {
        std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
            .map(PathBuf::from)
            .or_else(std::env::home_dir)
    })
}

fn agent_dir_from(
    profile: Option<std::ffi::OsString>,
    home: impl FnOnce() -> Option<PathBuf>,
) -> PathBuf {
    if let Some(dir) = profile.filter(|dir| !dir.is_empty()) {
        return dir.into();
    }
    let home = home().unwrap_or_default();
    host_join(&[&home.to_string_lossy(), ".omp", "agent"]).into()
}

/// node's `normalizeString`: `.` and `..` parts resolved, repeated separators folded.
pub fn normalize_parts(
    path: &[char],
    allow_above_root: bool,
    separator: char,
    is_separator: fn(char) -> bool,
) -> String {
    let mut res: Vec<char> = Vec::new();
    let mut last_segment_length: isize = 0;
    let mut last_slash: isize = -1;
    let mut dots: i32 = 0;
    let mut code = '\0';
    let last_separator = |res: &[char]| {
        res.iter()
            .rposition(|c| *c == separator)
            .map_or(-1, |at| at as isize)
    };
    for i in 0..=path.len() {
        if i < path.len() {
            code = path[i];
        } else if is_separator(code) {
            break;
        } else {
            code = '/';
        }
        let at = i as isize;
        if is_separator(code) {
            if last_slash == at - 1 || dots == 1 {
                // A repeated separator or a `.` part adds nothing.
            } else if dots == 2 {
                let ends_in_dots = res.len() >= 2
                    && last_segment_length == 2
                    && res[res.len() - 1] == '.'
                    && res[res.len() - 2] == '.';
                if !ends_in_dots {
                    if res.len() > 2 {
                        let cut = last_separator(&res);
                        if cut == -1 {
                            res.clear();
                            last_segment_length = 0;
                        } else {
                            res.truncate(cut as usize);
                            last_segment_length = res.len() as isize - 1 - last_separator(&res);
                        }
                        last_slash = at;
                        dots = 0;
                        continue;
                    } else if !res.is_empty() {
                        res.clear();
                        last_segment_length = 0;
                        last_slash = at;
                        dots = 0;
                        continue;
                    }
                }
                if allow_above_root {
                    if !res.is_empty() {
                        res.push(separator);
                    }
                    res.extend(['.', '.']);
                    last_segment_length = 2;
                }
            } else {
                if !res.is_empty() {
                    res.push(separator);
                }
                res.extend(&path[(last_slash + 1) as usize..i]);
                last_segment_length = at - last_slash - 1;
            }
            last_slash = at;
            dots = 0;
        } else if code == '.' && dots != -1 {
            dots += 1;
        } else {
            dots = -1;
        }
    }
    res.into_iter().collect()
}

/// `path.win32.normalize`.
pub fn normalize_win32(path: &str) -> String {
    let sep = |c: char| c == '/' || c == '\\';
    let chars: Vec<char> = path.chars().collect();
    let len = chars.len();
    if len == 0 {
        return ".".to_owned();
    }
    if len == 1 {
        return if chars[0] == '/' {
            "\\".to_owned()
        } else {
            path.to_owned()
        };
    }
    let slice = |from: usize, to: usize| chars[from..to].iter().collect::<String>();
    let mut root_end = 0;
    let mut device: Option<String> = None;
    let mut absolute = false;
    if sep(chars[0]) {
        absolute = true;
        if sep(chars[1]) {
            let mut j = 2;
            let mut last = j;
            while j < len && !sep(chars[j]) {
                j += 1;
            }
            if j < len && j != last {
                let first = slice(last, j);
                last = j;
                while j < len && sep(chars[j]) {
                    j += 1;
                }
                if j < len && j != last {
                    last = j;
                    while j < len && !sep(chars[j]) {
                        j += 1;
                    }
                    if j == len {
                        return format!("\\\\{first}\\{}\\", slice(last, len));
                    }
                    if j != last {
                        device = Some(format!("\\\\{first}\\{}", slice(last, j)));
                        root_end = j;
                    }
                }
            }
        } else {
            root_end = 1;
        }
    } else if chars[0].is_ascii_alphabetic() && chars[1] == ':' {
        device = Some(slice(0, 2));
        root_end = 2;
        if len > 2 && sep(chars[2]) {
            absolute = true;
            root_end = 3;
        }
    }
    let mut tail = if root_end < len {
        normalize_parts(&chars[root_end..], !absolute, '\\', |c| {
            c == '/' || c == '\\'
        })
    } else {
        String::new()
    };
    if tail.is_empty() && !absolute {
        tail.push('.');
    }
    if !tail.is_empty() && sep(chars[len - 1]) {
        tail.push('\\');
    }
    match device {
        None if absolute => format!("\\{tail}"),
        None => tail,
        Some(device) if absolute => format!("{device}\\{tail}"),
        Some(device) => format!("{device}{tail}"),
    }
}

/// `path.posix.normalize`.
fn normalize_posix(path: &str) -> String {
    if path.is_empty() {
        return ".".to_owned();
    }
    let absolute = path.starts_with('/');
    let trailing = path.ends_with('/');
    let chars: Vec<char> = path.chars().collect();
    let mut out = normalize_parts(&chars, !absolute, '/', |c| c == '/');
    if out.is_empty() {
        if absolute {
            return "/".to_owned();
        }
        out.push('.');
    } else if trailing {
        out.push('/');
    }
    if absolute { format!("/{out}") } else { out }
}

/// node's `path.join` of `win32` (`win`) or `posix`: the non-empty parts, normalized.
pub fn join(win: bool, parts: &[&str]) -> String {
    let joined = parts
        .iter()
        .filter(|part| !part.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join(if win { "\\" } else { "/" });
    if joined.is_empty() {
        return ".".to_owned();
    }
    if win {
        normalize_win32(&joined)
    } else {
        normalize_posix(&joined)
    }
}

/// Joins on the platform this core runs on (node's own `path.join` in main).
pub fn host_join(parts: &[&str]) -> String {
    join(cfg!(windows), parts)
}

fn win_separator(c: char) -> bool {
    c == '/' || c == '\\'
}

/// node's `path.isAbsolute` of `win32` (`win`) or `posix`.
pub fn is_absolute(win: bool, path: &str) -> bool {
    if !win {
        return path.starts_with('/');
    }
    let chars: Vec<char> = path.chars().collect();
    match chars.as_slice() {
        [first, ..] if win_separator(*first) => true,
        [drive, ':', third, ..] => drive.is_ascii_alphabetic() && win_separator(*third),
        _ => false,
    }
}

/// node's `path.resolve(path)` of `win32` (`win`) or `posix` against `cwd` (main's `process.cwd()`). On `win32` a
/// drive-relative path reads that drive's own folder from the `=C:` variable, as node does.
pub fn resolve(win: bool, path: &str, cwd: &str) -> String {
    if !win {
        let joined = if path.starts_with('/') {
            path.to_owned()
        } else {
            format!("{cwd}/{path}")
        };
        let chars: Vec<char> = joined.chars().collect();
        let tail = normalize_parts(&chars, !joined.starts_with('/'), '/', |c| c == '/');
        return if joined.starts_with('/') {
            format!("/{tail}")
        } else if tail.is_empty() {
            ".".to_owned()
        } else {
            tail
        };
    }
    let mut resolved_device = String::new();
    let mut resolved_tail = String::new();
    let mut resolved_absolute = false;
    for step in 0..2 {
        let current = if step == 0 {
            if path.is_empty() {
                continue;
            }
            path.to_owned()
        } else if resolved_device.is_empty() {
            cwd.to_owned()
        } else {
            let own =
                std::env::var(format!("={resolved_device}")).unwrap_or_else(|_| cwd.to_owned());
            let head: String = own.chars().take(2).collect();
            if !head.eq_ignore_ascii_case(&resolved_device) && own.chars().nth(2) == Some('\\') {
                format!("{resolved_device}\\")
            } else {
                own
            }
        };
        let chars: Vec<char> = current.chars().collect();
        let len = chars.len();
        let slice = |from: usize, to: usize| chars[from..to].iter().collect::<String>();
        let mut root_end = 0;
        let mut device = String::new();
        let mut absolute = false;
        if len == 1 {
            if win_separator(chars[0]) {
                root_end = 1;
                absolute = true;
            }
        } else if len > 1 && win_separator(chars[0]) {
            absolute = true;
            root_end = 1;
            if win_separator(chars[1]) {
                root_end = 0;
                let mut j = 2;
                let mut last = j;
                while j < len && !win_separator(chars[j]) {
                    j += 1;
                }
                if j < len && j != last {
                    let first = slice(last, j);
                    last = j;
                    while j < len && win_separator(chars[j]) {
                        j += 1;
                    }
                    if j < len && j != last {
                        last = j;
                        while j < len && !win_separator(chars[j]) {
                            j += 1;
                        }
                        if j == len || j != last {
                            device = format!("\\\\{first}\\{}", slice(last, j));
                            root_end = j;
                        }
                    }
                }
            }
        } else if len > 1 && chars[0].is_ascii_alphabetic() && chars[1] == ':' {
            device = slice(0, 2);
            root_end = 2;
            if len > 2 && win_separator(chars[2]) {
                absolute = true;
                root_end = 3;
            }
        }
        if !device.is_empty() {
            if resolved_device.is_empty() {
                resolved_device = device;
            } else if !device.eq_ignore_ascii_case(&resolved_device) {
                continue;
            }
        }
        if resolved_absolute {
            if !resolved_device.is_empty() {
                break;
            }
        } else {
            resolved_tail = format!("{}\\{resolved_tail}", slice(root_end, len));
            resolved_absolute = absolute;
            if absolute && !resolved_device.is_empty() {
                break;
            }
        }
    }
    let tail: Vec<char> = resolved_tail.chars().collect();
    let tail = normalize_parts(&tail, !resolved_absolute, '\\', win_separator);
    if resolved_absolute {
        format!("{resolved_device}\\{tail}")
    } else {
        let joined = format!("{resolved_device}{tail}");
        if joined.is_empty() {
            ".".to_owned()
        } else {
            joined
        }
    }
}

/// node's `path.dirname` of `win32` (`win`) or `posix`. A `win32` UNC root keeps its trailing separator and a path
/// that is only `\\server\share` answers itself, so `\\?\UNC\server\share` answers `\\?\UNC\server` where
/// `std::path::Path::parent` has none.
pub fn dirname(win: bool, path: &str) -> String {
    let chars: Vec<char> = path.chars().collect();
    let len = chars.len();
    if len == 0 {
        return ".".to_owned();
    }
    let sep = |c: char| if win { win_separator(c) } else { c == '/' };
    let slice = |to: usize| chars[..to].iter().collect::<String>();
    if !win {
        let has_root = chars[0] == '/';
        let mut end = None;
        let mut matched_slash = true;
        for i in (1..len).rev() {
            if chars[i] == '/' {
                if !matched_slash {
                    end = Some(i);
                    break;
                }
            } else {
                matched_slash = false;
            }
        }
        return match end {
            None if has_root => "/".to_owned(),
            None => ".".to_owned(),
            Some(1) if has_root => "//".to_owned(),
            Some(end) => slice(end),
        };
    }
    if len == 1 {
        return if sep(chars[0]) {
            path.to_owned()
        } else {
            ".".to_owned()
        };
    }
    let mut root_end = None;
    let mut offset = 0;
    if sep(chars[0]) {
        root_end = Some(1);
        offset = 1;
        if sep(chars[1]) {
            let mut j = 2;
            let mut last = j;
            while j < len && !sep(chars[j]) {
                j += 1;
            }
            if j < len && j != last {
                last = j;
                while j < len && sep(chars[j]) {
                    j += 1;
                }
                if j < len && j != last {
                    last = j;
                    while j < len && !sep(chars[j]) {
                        j += 1;
                    }
                    if j == len {
                        return path.to_owned();
                    }
                    if j != last {
                        root_end = Some(j + 1);
                        offset = j + 1;
                    }
                }
            }
        }
    } else if chars[0].is_ascii_alphabetic() && chars[1] == ':' {
        let end = if len > 2 && sep(chars[2]) { 3 } else { 2 };
        root_end = Some(end);
        offset = end;
    }
    let mut end = None;
    let mut matched_slash = true;
    for i in (offset..len).rev() {
        if sep(chars[i]) {
            if !matched_slash {
                end = Some(i);
                break;
            }
        } else {
            matched_slash = false;
        }
    }
    match end.or(root_end) {
        Some(end) => slice(end),
        None => ".".to_owned(),
    }
}

/// The separator of a PATH list on this computer (node's `path.delimiter`).
pub const DELIMITER: char = if cfg!(windows) { ';' } else { ':' };

#[cfg(test)]
mod tests {
    use super::*;

    /// `(path, resolve(path), dirname(resolve(path)), dirname(path))` as node v24.13.0 answers them.
    const WIN32: &[(&str, &str, &str, &str)] = &[
        (
            "\\\\?\\UNC\\server\\share",
            "\\\\?\\UNC\\server\\share",
            "\\\\?\\UNC\\server",
            "\\\\?\\UNC\\server",
        ),
        (
            "\\\\?\\UNC\\server\\share\\",
            "\\\\?\\UNC\\server\\share",
            "\\\\?\\UNC\\server",
            "\\\\?\\UNC\\server",
        ),
        (
            "\\\\?\\UNC\\server\\share\\repo",
            "\\\\?\\UNC\\server\\share\\repo",
            "\\\\?\\UNC\\server\\share",
            "\\\\?\\UNC\\server\\share",
        ),
        (
            "\\\\server\\share\\x\\..\\y\\",
            "\\\\server\\share\\y",
            "\\\\server\\share\\",
            "\\\\server\\share\\x\\..",
        ),
        (
            "\\\\server\\share",
            "\\\\server\\share\\",
            "\\\\server\\share\\",
            "\\\\server\\share",
        ),
        (
            "\\\\server\\share\\",
            "\\\\server\\share\\",
            "\\\\server\\share\\",
            "\\\\server\\share\\",
        ),
        ("C:\\a\\..\\b\\", "C:\\b", "C:\\", "C:\\a\\.."),
        ("C:/a//b/./c", "C:\\a\\b\\c", "C:\\a\\b", "C:/a//b/."),
        ("c:\\", "c:\\", "c:\\", "c:\\"),
        ("C:\\", "C:\\", "C:\\", "C:\\"),
        (
            "\\\\?\\C:\\x\\y",
            "\\\\?\\C:\\x\\y",
            "\\\\?\\C:\\x",
            "\\\\?\\C:\\x",
        ),
        (
            "//server/share/a",
            "\\\\server\\share\\a",
            "\\\\server\\share\\",
            "//server/share/",
        ),
        (
            "\\\\.\\pipe\\x",
            "\\\\.\\pipe\\x",
            "\\\\.\\pipe\\",
            "\\\\.\\pipe\\",
        ),
    ];
    const POSIX: &[(&str, &str, &str, &str)] = &[
        ("/a/b/./", "/a/b", "/a", "/a/b"),
        ("//a", "/a", "/", "//"),
        ("/", "/", "/", "/"),
        ("/a/../..", "/", "/", "/a/.."),
        ("//", "/", "/", "/"),
        ("/a//b", "/a/b", "/a", "/a/"),
        ("/tmp/r", "/tmp/r", "/tmp", "/tmp"),
        ("/tmp/r/./", "/tmp/r", "/tmp", "/tmp/r"),
        ("/a/b/c/", "/a/b/c", "/a/b", "/a/b"),
    ];

    #[test]
    fn resolve_and_dirname_answer_as_node_does() {
        for (win, table) in [(true, WIN32), (false, POSIX)] {
            for &(path, resolved, parent, own) in table {
                assert_eq!(resolve(win, path, "/unused"), resolved, "resolve {path:?}");
                assert_eq!(dirname(win, resolved), parent, "dirname {resolved:?}");
                assert_eq!(dirname(win, path), own, "dirname {path:?}");
            }
        }
    }

    #[test]
    fn a_verbatim_unc_share_root_has_node_s_parent_and_none_of_rust_s() {
        let root = r"\\?\UNC\server\share";
        assert_eq!(dirname(true, root), r"\\?\UNC\server");
        #[cfg(windows)]
        assert_eq!(std::path::Path::new(root).parent(), None);
    }

    #[test]
    fn a_rooted_path_without_a_drive_takes_the_folder_s_drive() {
        assert_eq!(resolve(true, r"\x\..\y", r"D:\work"), r"D:\y");
        assert_eq!(resolve(true, "", r"D:\work\"), r"D:\work");
        assert_eq!(resolve(false, "a/../b", "/work"), "/work/b");
    }

    #[test]
    fn absolute_paths_are_node_s() {
        for &(path, win32, posix) in &[
            ("", false, false),
            ("C:", false, false),
            ("C:x", false, false),
            ("\\x", true, false),
            ("/x", true, true),
            ("x", false, false),
            ("\\\\", true, false),
            ("a:/", true, false),
        ] {
            assert_eq!(is_absolute(true, path), win32, "win32 {path:?}");
            assert_eq!(is_absolute(false, path), posix, "posix {path:?}");
        }
    }

    #[test]
    fn omp_profile_uses_the_override_verbatim_or_the_home_default() {
        let explicit = "relative profile/../🦊";
        assert_eq!(
            agent_dir_from(Some(explicit.into()), || panic!("unused home")),
            PathBuf::from(explicit)
        );
        let home = std::path::Path::new("test-home/temp/..");
        for profile in [None, Some("".into())] {
            assert_eq!(
                agent_dir_from(profile, || Some(home.into())),
                PathBuf::from("test-home").join(".omp").join("agent")
            );
        }
        assert_eq!(
            agent_dir_from(None, || Some(PathBuf::new())),
            PathBuf::from(".omp").join("agent")
        );
    }
}
