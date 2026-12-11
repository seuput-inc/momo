//! The bridge guard reads shell paths lexically on every OS, including Windows paths on a Mac.
//! The approval scan checks a writer's targets in the same order as the bridge's `writerTargets`.

use super::Scope;

fn has_drive(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

pub(super) fn normalize_path(value: &str, base: &str) -> String {
    let raw = value.replace('\\', "/");
    let joined = if raw.starts_with('/') || (has_drive(&raw) && raw[2..].starts_with('/')) {
        raw
    } else {
        format!("{}/{raw}", base.replace('\\', "/").trim_end_matches('/'))
    };
    let (drive, rest) = if has_drive(&joined) {
        joined.split_at(2)
    } else {
        ("", joined.as_str())
    };
    let mut components = Vec::new();
    for part in rest.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                components.pop();
            }
            other => components.push(other),
        }
    }
    format!("{}/{}", drive.to_ascii_lowercase(), components.join("/"))
}

pub(super) fn is_inside(path: &str, root: &str) -> bool {
    fn below(path: &str, root: &str) -> bool {
        path == root
            || path
                .strip_prefix(root)
                .is_some_and(|rest| rest.starts_with('/'))
    }
    let root = root.trim_end_matches('/');
    if cfg!(any(windows, target_os = "macos")) {
        below(&path.to_lowercase(), &root.to_lowercase())
    } else {
        below(path, root)
    }
}

pub(super) fn resolve_word(word: &str, cwd: &str) -> Option<String> {
    let home = word.strip_prefix('~').is_some_and(|rest| {
        rest.is_empty()
            || rest.starts_with('/')
            || rest.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
    });
    if home || word.contains(['$', '`']) {
        return None;
    }
    Some(normalize_path(word, cwd))
}

pub(super) fn write_path_problem(
    word: &str,
    cwd: &str,
    root: &str,
    allow_scratch: bool,
) -> Option<String> {
    if word.is_empty() {
        return None;
    }
    let Some(path) = resolve_word(word, cwd) else {
        return Some(format!(
            "cannot verify that \"{word}\" stays inside the worktree"
        ));
    };
    let scratch = [
        "/dev/",
        "/tmp/",
        "/private/tmp/",
        "/var/folders/",
        "/private/var/folders/",
    ];
    if allow_scratch && scratch.iter().any(|prefix| path.starts_with(prefix)) {
        return None;
    }
    if !is_inside(&path, root) {
        return Some(format!("\"{word}\" is outside your worktree"));
    }
    // The bridge slices the original path at root.length (UTF-16) after its case-folded containment check.
    let under_git = if let Some(relative) = path.strip_prefix(root) {
        relative.split('/').any(|part| part == ".git")
    } else {
        let suffix: Vec<_> = path
            .encode_utf16()
            .skip(root.encode_utf16().count())
            .collect();
        suffix
            .split(|c| *c == u16::from(b'/'))
            .any(|part| part.iter().copied().eq(".git".encode_utf16()))
    };
    under_git.then(|| format!("\"{word}\" is inside .git"))
}

fn non_flags(args: &[String], valued: impl Fn(&str) -> bool) -> Vec<&str> {
    let mut words = Vec::new();
    let mut args = args.iter().map(String::as_str);
    while let Some(arg) = args.next() {
        if arg == "--" {
            words.extend(args);
            break;
        }
        if !arg.starts_with('-') {
            words.push(arg);
        } else if valued(arg) {
            args.next();
        }
    }
    words
}

fn destination(args: &[String]) -> (Vec<&str>, Option<&str>) {
    let mut sources = non_flags(args, |_| false);
    if let Some(joined) = args
        .iter()
        .find_map(|arg| arg.strip_prefix("--target-directory="))
    {
        return (sources, Some(joined));
    }
    if let Some(dest) = args
        .windows(2)
        .find(|pair| matches!(pair[0].as_str(), "-t" | "--target-directory"))
        .map(|pair| pair[1].as_str())
    {
        if let Some(index) = sources.iter().position(|word| *word == dest) {
            sources.remove(index);
        }
        return (sources, Some(dest));
    }
    let dest = sources.pop();
    (sources, dest)
}

fn takes_script(flag: &str) -> bool {
    matches!(flag, "-f" | "--file" | "--expression")
        || flag
            .strip_prefix('-')
            .and_then(|s| s.strip_suffix('e'))
            .is_some_and(|letters| {
                letters
                    .bytes()
                    .all(|c| c.is_ascii_alphabetic() && c != b'i')
            })
}

fn system_or_home(word: &str) -> bool {
    word.starts_with('~')
        || word.starts_with("$HOME")
        || word.starts_with("${HOME}")
        || matches!(word, "/" | "/*")
        || word.strip_prefix('/').is_some_and(|rest| {
            matches!(
                rest.split('/').next().unwrap_or(""),
                "etc"
                    | "usr"
                    | "bin"
                    | "sbin"
                    | "var"
                    | "opt"
                    | "Users"
                    | "home"
                    | "System"
                    | "Library"
                    | "root"
                    | "Applications"
            )
        })
}

const DELETERS: &[&str] = &["rm", "rmdir", "unlink", "shred", "trash", "mv", "srm"];
const FIND_OUTPUT: &[&str] = &["-fprint", "-fprint0", "-fprintf", "-fls"];

fn find_problem(args: &[String], check: impl Fn(&str) -> Option<String>) -> Option<String> {
    let writes = args.iter().any(|arg| {
        matches!(
            arg.as_str(),
            "-delete" | "-exec" | "-execdir" | "-ok" | "-fdelete"
        ) || FIND_OUTPUT.contains(&arg.as_str())
    });
    if !writes {
        return None;
    }
    let mut roots: Vec<&str> = args
        .iter()
        .map(String::as_str)
        .take_while(|arg| !arg.starts_with('-') && !matches!(*arg, "(" | "!"))
        .collect();
    if roots.is_empty() {
        roots.push(".");
    }
    if let Some(reason) = roots.iter().find_map(|root| check(root)) {
        return Some(reason);
    }
    if args.iter().any(|arg| arg == "-delete") {
        let names: Vec<_> = args
            .windows(2)
            .filter(|pair| matches!(pair[0].as_str(), "-name" | "-iname"))
            .map(|pair| &pair[1])
            .collect();
        for root in roots {
            for name in &names {
                if let Some(reason) = check(&format!("{}/**/{name}", root.trim_end_matches('/'))) {
                    return Some(reason);
                }
            }
        }
    }
    args.windows(2)
        .filter(|pair| FIND_OUTPUT.contains(&pair[0].as_str()))
        .find_map(|pair| check(&pair[1]))
}

pub(super) fn writer_command(
    name: &str,
    argv: &[String],
    scope: &Scope,
    cwd: &str,
) -> Option<String> {
    let args = argv.get(1..).unwrap_or_default();
    if !scope.paths {
        return (DELETERS.contains(&name)
            && non_flags(args, |_| false).into_iter().any(system_or_home))
        .then(|| "deleting outside the worktree is never allowed".to_owned());
    }
    let scratch = matches!(
        name,
        "cp" | "rsync" | "install" | "scp" | "tee" | "touch" | "mkdir" | "curl" | "wget"
    );
    let check = |word: &str| write_path_problem(word, cwd, &scope.root, scratch);
    match name {
        "mv" | "cp" | "rsync" | "install" | "ln" | "scp" => {
            let (sources, dest) = destination(args);
            if name == "mv"
                && let Some(problem) = sources.into_iter().find_map(check)
            {
                return Some(problem);
            }
            dest.and_then(check)
        }
        "patch" => {
            let files = non_flags(args, |flag| {
                matches!(
                    flag,
                    "-i" | "--input"
                        | "-d"
                        | "--directory"
                        | "-p"
                        | "--strip"
                        | "-r"
                        | "--reject-file"
                        | "-o"
                        | "--output"
                )
            });
            files.first().and_then(|file| check(file)).or_else(|| {
                args.windows(2)
                    .find(|pair| matches!(pair[0].as_str(), "-o" | "--output"))
                    .and_then(|pair| check(&pair[1]))
            })
        }
        "dd" => args
            .iter()
            .filter_map(|arg| arg.strip_prefix("of="))
            .find_map(check),
        "sed" | "perl" => {
            let inplace = args.iter().any(|arg| {
                arg.starts_with("--in-place")
                    || arg.strip_prefix('-').is_some_and(|flags| {
                        flags
                            .bytes()
                            .take_while(u8::is_ascii_alphabetic)
                            .any(|c| c == b'i')
                    })
            });
            if !inplace {
                return None;
            }
            let scripted = args.iter().any(|arg| {
                takes_script(arg) || arg.starts_with("--expression=") || arg.starts_with("--file=")
            });
            non_flags(args, takes_script)
                .into_iter()
                .filter(|word| !word.is_empty())
                .skip(usize::from(!scripted))
                .find_map(check)
        }
        "curl" | "wget" => args
            .windows(2)
            .filter(|pair| match name {
                "curl" => matches!(pair[0].as_str(), "-o" | "--output"),
                _ => matches!(pair[0].as_str(), "-O" | "-P"),
            })
            .find_map(|pair| check(&pair[1])),
        "find" => find_problem(args, check),
        "truncate" => non_flags(args, |flag| {
            matches!(flag, "-s" | "--size" | "-r" | "--reference")
        })
        .into_iter()
        .find_map(check),
        name if DELETERS.contains(&name) || path_only_writer(name) => {
            non_flags(args, |_| false).into_iter().find_map(check)
        }
        _ => None,
    }
}

fn path_only_writer(name: &str) -> bool {
    matches!(
        name,
        "tee" | "touch" | "mkdir" | "chmod" | "chown" | "chgrp" | "mkfifo" | "mknod" | "sponge"
        // The bridge's PATH_ONLY_WRITERS is a JS object; its inherited names also receive the path check.
        | "constructor" | "__defineGetter__" | "__defineSetter__" | "hasOwnProperty" | "__lookupGetter__"
        | "__lookupSetter__" | "isPrototypeOf" | "propertyIsEnumerable" | "toLocaleString" | "toString"
        | "valueOf" | "__proto__"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_lexical_across_platforms_and_dynamic_words_have_no_location() {
        assert_eq!(normalize_path(r"C:\wk\p\.\..\q", "/"), "c:/wk/q");
        assert_eq!(normalize_path("../f//", "D:/work/src/"), "d:/work/f");
        assert_eq!(normalize_path("C:relative", "/home"), "/home/C:relative");
        assert_eq!(resolve_word("~7", "/root").as_deref(), Some("/root/~7"));
        for word in ["~", "~/a", "~alice", "$dir", "dir/`cmd`"] {
            assert_eq!(resolve_word(word, "/root"), None, "{word}");
        }
    }

    #[test]
    fn scratch_and_git_rules_use_the_resolved_target_and_the_named_word_in_the_reason() {
        let check = |word, scratch| write_path_problem(word, "/repo", "/repo", scratch);
        assert_eq!(check("/tmp/test", true), None);
        assert_eq!(
            check("/tmp/test", false).as_deref(),
            Some("\"/tmp/test\" is outside your worktree")
        );
        assert_eq!(
            check("../repo2", true).as_deref(),
            Some("\"../repo2\" is outside your worktree")
        );
        assert_eq!(
            check("dir/../.git/config", false).as_deref(),
            Some("\"dir/../.git/config\" is inside .git")
        );
        assert_eq!(
            check("$var", true).as_deref(),
            Some("cannot verify that \"$var\" stays inside the worktree")
        );
        assert_eq!(check(".github/test", false), None);
    }

    #[test]
    fn checks_move_sources_before_the_named_destination_and_preserves_double_dash() {
        let args = ["-t", "/other", "--", "-a", "/source"].map(str::to_owned);
        assert_eq!(destination(&args), (vec!["-a", "/source"], Some("/other")));
        let args = ["one", "--target-directory=/named", "two"].map(str::to_owned);
        assert_eq!(destination(&args), (vec!["one", "two"], Some("/named")));
    }

    #[test]
    fn checks_the_targets_the_command_writes_and_applies_its_scratch_permission() {
        let scope = Scope {
            root: "/repo".into(),
            paths: true,
            child: false,
            release_scope: false,
            remote: "origin".into(),
            default_branch: "main".into(),
        };
        for (command, rejected) in [
            ("mv ../src target", Some("../src")),
            ("cp ../src target", None),
            ("ln src /tmp/link", Some("/tmp/link")),
            ("truncate --reference ../src target", None),
            ("dd if=../src of=../dest", Some("../dest")),
            ("sed -ie s/x/y/ ../dest", Some("../dest")),
            ("perl -ne code ../src", None),
            ("patch -i ../src target -o ../dest", Some("../dest")),
            ("curl --output /tmp/artifact", None),
            ("wget -P ../dir", Some("../dir")),
        ] {
            let argv: Vec<_> = command
                .split_ascii_whitespace()
                .map(str::to_owned)
                .collect();
            assert_eq!(
                writer_command(&argv[0], &argv, &scope, "/repo"),
                rejected.map(|word| format!("\"{word}\" is outside your worktree")),
                "{command}"
            );
        }
    }

    #[test]
    fn find_checks_roots_then_deletion_patterns_then_written_listing_paths() {
        let check = |word: &str| write_path_problem(word, "/repo", "/repo", false);
        let args = ["src", "-delete", "-iname", ".git", "-fprint", "../log"].map(str::to_owned);
        assert_eq!(
            find_problem(&args, check).as_deref(),
            Some("\"src/**/.git\" is inside .git")
        );
        assert_eq!(
            find_problem(&args[1..], check).as_deref(),
            Some("\"./**/.git\" is inside .git")
        );
        let args = ["src", "-name", "file", "-fprintf", "../log"].map(str::to_owned);
        assert_eq!(
            find_problem(&args, check).as_deref(),
            Some("\"../log\" is outside your worktree")
        );
    }
}
