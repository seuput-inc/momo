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

/// node's `path.dirname` of `win32` (`win`) or `posix`.
pub fn dirname(win: bool, path: &str) -> String {
    let sep = |c: char| c == '/' || (win && c == '\\');
    // The root a path keeps: `/`, `C:\`, `C:`.
    let root = if win && path.len() >= 2 && path.as_bytes()[1] == b':' {
        if path[2..].starts_with(sep) { 3 } else { 2 }
    } else {
        usize::from(path.starts_with(sep))
    };
    let rest = &path[root..];
    let trimmed = rest.trim_end_matches(sep);
    match trimmed.rfind(sep) {
        Some(at) => {
            let head = trimmed[..at].trim_end_matches(sep);
            if head.is_empty() {
                path[..root.max(1)].to_owned()
            } else {
                format!("{}{head}", &path[..root])
            }
        }
        None if root > 0 => path[..root].to_owned(),
        None => ".".to_owned(),
    }
}

/// The separator of a PATH list on this computer (node's `path.delimiter`).
pub const DELIMITER: char = if cfg!(windows) { ';' } else { ':' };

#[cfg(test)]
mod tests {
    use super::*;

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
