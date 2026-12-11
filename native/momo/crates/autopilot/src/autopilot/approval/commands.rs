//! Command-specific card rules, in the same order as the bridge's `analyzeSimple`.

use super::{Scope, is_inside, normalize_path, write_path_problem};

fn has_any(args: &[String], flags: &[&str]) -> bool {
    args.iter().any(|arg| flags.contains(&arg.as_str()))
}

fn short_letters(arg: &str) -> &str {
    arg.strip_prefix('-')
        .filter(|letters| letters.bytes().all(|c| c.is_ascii_alphabetic()))
        .unwrap_or("")
}

/// A version tag is v followed by an ASCII digit, then zero or more word characters, dots, dashes or plus signs.
fn version_tag(tag: &str) -> bool {
    let Some(rest) = tag.strip_prefix('v') else {
        return false;
    };
    rest.as_bytes().first().is_some_and(u8::is_ascii_digit)
        && rest
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.-+".contains(&c))
}

fn tag_refspec(spec: &str) -> bool {
    if let Some((from, to)) = spec.split_once(':') {
        return [from, to]
            .iter()
            .all(|s| s.strip_prefix("refs/tags/").is_some_and(version_tag));
    }
    version_tag(spec.strip_prefix("refs/tags/").unwrap_or(spec))
}

fn git_push(args: &[String], scope: &Scope) -> Option<String> {
    let mut positional = Vec::new();
    let mut tags = false;
    let mut iter = args.iter().map(String::as_str);
    while let Some(arg) = iter.next() {
        if arg == "--" {
            positional.extend(iter);
            break;
        }
        if arg.starts_with("--") {
            let flag = arg.split('=').next().unwrap_or(arg);
            match flag {
                "--force" | "--force-if-includes" => {
                    return Some("force push is never allowed".into());
                }
                name if name.starts_with("--force-with-lease") => {
                    return Some("force push is never allowed".into());
                }
                "--mirror" | "--prune" | "--all" => {
                    return Some(format!("git push {flag} is never allowed"));
                }
                "--delete" => return Some("deleting remote refs is never allowed".into()),
                "--receive-pack" | "--exec" => {
                    return Some(format!("git push {flag} runs a program"));
                }
                "--tags" | "--follow-tags" => tags = true,
                "--repo" | "--push-option" if !arg.contains('=') => {
                    iter.next();
                }
                _ => {}
            }
        } else if arg.starts_with('-') && arg.len() > 1 {
            let letters = short_letters(arg);
            if letters.contains('f') {
                return Some("force push is never allowed".into());
            }
            if letters.contains('d') {
                return Some("deleting remote refs is never allowed".into());
            }
            if letters == "o" {
                iter.next();
            }
        } else {
            positional.push(arg);
        }
    }
    let (remote, refs) = positional.split_first().unwrap_or((&"", &[]));
    for spec in refs {
        if spec.starts_with('+') {
            return Some("a +refspec is a force push and is never allowed".into());
        }
        if spec.starts_with(':') {
            return Some(
                "pushing an empty source deletes a remote ref and is never allowed".into(),
            );
        }
    }
    if !scope.release_scope {
        return Some(
            if scope.child {
                "a child session never pushes"
            } else {
                "pushing is done by the runtime after a green cycle (ship level), never by you"
            }
            .into(),
        );
    }
    if remote.is_empty() || *remote != scope.remote {
        return Some(format!(
            "only the configured remote \"{}\" may be pushed to (by name, not by URL)",
            scope.remote
        ));
    }
    if refs.is_empty() {
        return (!tags).then(|| {
            "a release push needs an explicit refspec (HEAD:<default branch> or a version tag)"
                .into()
        });
    }
    let branch = &scope.default_branch;
    let mut specs = refs.iter().copied();
    while let Some(spec) = specs.next() {
        if spec == "tag" {
            specs.next();
        } else if spec != format!("HEAD:{branch}")
            && spec != format!("HEAD:refs/heads/{branch}")
            && !tag_refspec(spec)
        {
            return Some(format!(
                "a release may only push HEAD:{branch} (fast-forward) or a version tag, not \"{spec}\""
            ));
        }
    }
    None
}

fn git_tag(args: &[String], scope: &Scope) -> Option<String> {
    if has_any(args, &["-d", "--delete", "-f", "--force"]) {
        return Some("deleting or moving a tag is never allowed".into());
    }
    let listing = has_any(args, &["-l", "--list", "-n", "-v", "--verify"])
        || args.iter().any(|arg| {
            ["--contains", "--points-at", "--merged", "--no-merged"]
                .iter()
                .any(|p| arg.starts_with(p))
        });
    let creating = args.iter().any(|arg| !arg.starts_with('-'))
        || has_any(args, &["-a", "-s", "-m", "-F", "--annotate", "--sign"]);
    (creating && !listing && !scope.release_scope)
        .then(|| "creating a tag is only allowed while a release is due or requested".into())
}

fn dangerous_git_config(config: &str) -> bool {
    let key = config.to_ascii_lowercase();
    [
        "alias.",
        "core.sshcommand",
        "core.hookspath",
        "core.editor",
        "core.pager",
        "core.fsmonitor",
        "core.askpass",
        "core.gitproxy",
        "url.",
        "remote.",
        "credential.",
        "include",
        "filter.",
        "diff.external",
        "http.",
        "protocol.",
        "push.",
        "receive.",
        "uploadpack.",
    ]
    .iter()
    .any(|prefix| key.starts_with(prefix))
}

fn git_config_write(args: &[String]) -> bool {
    if has_any(
        args,
        &[
            "--get",
            "--get-all",
            "--get-regexp",
            "--get-urlmatch",
            "-l",
            "--list",
            "--show-origin",
            "--show-scope",
            "--name-only",
        ],
    ) {
        return false;
    }
    has_any(
        args,
        &[
            "--add",
            "--replace-all",
            "--unset",
            "--unset-all",
            "--rename-section",
            "--remove-section",
            "--edit",
            "-e",
        ],
    ) || args
        .iter()
        .filter(|arg| !arg.starts_with('-'))
        .nth(1)
        .is_some()
}

fn changes_branch(arg: &str) -> bool {
    let letters = short_letters(arg);
    matches!(arg, "--delete" | "--move" | "--force" | "--copy")
        || letters.contains(['d', 'D', 'm', 'M', 'f'])
        || (!letters.is_empty() && letters.bytes().all(|c| c == b'C'))
}

fn git(argv: &[String], scope: &Scope, cwd: &str) -> Option<String> {
    let mut directory = cwd.to_owned();
    let mut selected_cwd = None;
    let mut configs = Vec::new();
    let mut iter = argv[1..].iter();
    let mut sub = "";
    while let Some(word) = iter.next() {
        if !word.starts_with('-') {
            sub = word;
            break;
        }
        let (flag, inline) = if word.starts_with("--") {
            word.split_once('=')
                .map_or((word.as_str(), None), |(flag, value)| (flag, Some(value)))
        } else {
            (word.as_str(), None)
        };
        let mut value = || {
            inline
                .or_else(|| iter.next().map(String::as_str))
                .unwrap_or("")
        };
        match flag {
            "-C" => {
                let path = value();
                let here = matches!(path, "$PWD" | "${PWD}");
                if !here {
                    directory = normalize_path(path, &directory);
                }
                selected_cwd = Some(if !here && path.contains(['$', '`', '~']) {
                    "\0unresolvable".to_owned()
                } else {
                    directory.clone()
                });
            }
            "-c" | "--config-env" => configs.push(value()),
            "--git-dir" | "--work-tree" => {
                return Some("git --git-dir/--work-tree reaches outside the worktree".into());
            }
            "--namespace" | "--super-prefix" | "--exec-path" => {
                value();
            }
            _ => {}
        }
    }
    if selected_cwd
        .is_some_and(|p| p == "\0unresolvable" || (scope.paths && !is_inside(&p, &scope.root)))
    {
        return Some("git -C points outside your worktree".into());
    }
    if let Some(config) = configs.iter().find(|c| dangerous_git_config(c)) {
        let key = config.split('=').next().unwrap_or(config);
        return Some(format!(
            "git -c {key} would change aliases, hooks, remotes or credentials"
        ));
    }
    let args = iter.as_slice();
    let first = args.first().map(String::as_str);
    let has = |flags: &[&str]| has_any(args, flags);
    let starts = |prefix: &str| args.iter().any(|arg| arg.starts_with(prefix));
    let reason = match sub {
        "push" => return git_push(args, scope),
        "tag" => return git_tag(args, scope),
        "reset" => "git reset is never allowed (undo with git revert)",
        "clean" => "git clean is never allowed",
        "checkout" if !matches!(first, Some("-b" | "-c")) || has(&["--", "-f", "--force"]) => {
            "git checkout can overwrite changes (use git switch, or git revert)"
        }
        "switch" if has(&["-f", "--force", "--discard-changes", "-C", "--force-create"]) => {
            "git switch would discard changes"
        }
        "restore" if !has(&["--staged", "-S"]) || has(&["--worktree", "-W"]) => {
            "git restore would overwrite changes"
        }
        "stash" if matches!(first, Some("drop" | "clear")) => "dropping stashes is never allowed",
        "branch" if args.iter().any(|arg| changes_branch(arg)) => {
            "deleting, renaming or force-moving a branch is never allowed"
        }
        "rebase" => "git rebase rewrites history and is never allowed",
        "commit" if starts("--amend") => "git commit --amend rewrites history and is never allowed",
        "pull" if has(&["-r"]) || starts("--rebase") => {
            "git pull --rebase rewrites history and is never allowed"
        }
        "filter-branch" | "filter-repo" => "rewriting history is never allowed",
        "reflog" if matches!(first, Some("expire" | "delete")) => {
            "pruning the reflog is never allowed"
        }
        "gc" if starts("--prune") => "git gc --prune is never allowed",
        "prune" => "git prune is never allowed",
        "update-ref" => "git update-ref moves refs directly and is never allowed",
        "worktree" if first == Some("remove") && has(&["--force", "-f"]) => {
            "git worktree remove --force is never allowed"
        }
        "remote"
            if args
                .iter()
                .find(|arg| !arg.starts_with('-'))
                .is_some_and(|arg| !matches!(arg.as_str(), "show" | "get-url")) =>
        {
            "changing remotes is never allowed"
        }
        "config" if git_config_write(args) => "git config writes are never allowed",
        _ => return None,
    };
    Some(reason.into())
}

fn run_download(argv: &[String], scope: &Scope, cwd: &str) -> Option<String> {
    let mut iter = argv.iter().map(String::as_str);
    let dir = iter
        .find(|arg| matches!(*arg, "-D" | "--dir") || arg.starts_with("--dir="))
        .and_then(|flag| flag.strip_prefix("--dir=").or_else(|| iter.next()));
    let Some(dir) = dir.filter(|dir| !dir.is_empty()) else {
        return Some("gh run download needs -D <dir> inside your worktree".into());
    };
    if scope.paths {
        write_path_problem(dir, cwd, &scope.root, true)
    } else {
        None
    }
}

fn api_writes(args: &[String]) -> bool {
    args.iter().enumerate().any(|(k, arg)| {
        if matches!(arg.as_str(), "-X" | "--method") {
            return !args
                .get(k + 1)
                .is_some_and(|method| method.eq_ignore_ascii_case("get"));
        }
        if let Some(method) = arg.strip_prefix("--method=") {
            return !method.eq_ignore_ascii_case("get");
        }
        if let Some(method) = arg.strip_prefix("-X")
            && method
                .chars()
                .next()
                .is_some_and(|c| !matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}'))
        {
            return !method.eq_ignore_ascii_case("get");
        }
        matches!(
            arg.split('=').next(),
            Some("-f" | "-F" | "--field" | "--raw-field" | "--input")
        )
    })
}

fn gh(argv: &[String], scope: &Scope, cwd: &str) -> Option<String> {
    let rest = &argv[1..];
    let mut words = Vec::new();
    let mut iter = rest.iter().map(String::as_str);
    while let Some(arg) = iter.next() {
        if matches!(arg, "-R" | "--repo") {
            iter.next();
        } else if !arg.starts_with('-') {
            words.push(arg);
            if words.len() == 2 {
                break;
            }
        } else if words.first() == Some(&"api") {
            break;
        }
    }
    let group = words.first().copied().unwrap_or("");
    let joined = words.join(" ");
    let key =
        joined.trim_matches(|c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}');
    if group == "repo" && words.get(1) == Some(&"delete") {
        return Some("gh repo delete is never allowed".into());
    }
    if group == "api" {
        return api_writes(rest).then(|| "gh api writes are not allowed".into());
    }
    if group == "search"
        || matches!(
            key,
            "pr view"
                | "pr list"
                | "pr diff"
                | "pr checks"
                | "pr status"
                | "issue view"
                | "issue list"
                | "issue status"
                | "run list"
                | "run view"
                | "repo view"
                | "release view"
                | "release list"
                | "workflow list"
                | "workflow view"
                | "auth status"
                | "search"
                | "status"
        )
    {
        return None;
    }
    if key == "run download" {
        return run_download(argv, scope, cwd);
    }
    if scope.release_scope
        && (matches!(key, "workflow run" | "run watch")
            || (key == "run rerun" && has_any(rest, &["--failed"])))
    {
        return None;
    }
    Some(if matches!(group, "workflow" | "run") {
        format!("gh {key} is only allowed while a release is due or requested")
    } else {
        let label = if key.is_empty() { group } else { key };
        format!("gh {label} changes GitHub state and is not allowed")
    })
}

fn publishes(name: &str, verb: &str) -> bool {
    matches!(
        (name, verb),
        (
            "cargo" | "poetry" | "uv" | "vsce" | "ovsx" | "gradle",
            "publish"
        ) | ("twine", "upload")
            | ("docker", "push" | "login")
            | ("gem", "push")
            | ("mvn", "deploy")
    )
}

fn package_or_settings(name: &str, args: &[String]) -> Option<String> {
    let mut words = args
        .iter()
        .map(String::as_str)
        .filter(|arg| !arg.starts_with('-'));
    let verb = words.next().unwrap_or("");
    if publishes(name, verb) {
        return Some(format!(
            "{name} {verb} publishes artifacts and is not allowed"
        ));
    }
    let publish_mode = |mode: &str| matches!(mode, "always" | "onTag" | "onTagOrDraft");
    if args
        .windows(2)
        .any(|pair| matches!(pair[0].as_str(), "--publish" | "-p") && publish_mode(&pair[1]))
        || args
            .iter()
            .any(|arg| arg.strip_prefix("--publish=").is_some_and(publish_mode))
    {
        return Some("--publish always publishes artifacts and is not allowed".into());
    }
    if matches!(
        name,
        "npm" | "pnpm" | "yarn" | "bun" | "npx" | "bunx" | "corepack"
    ) {
        let next = words.next();
        if verb == "publish"
            || (verb == "npm" && next == Some("publish"))
            || (verb == "dist-tag" && next != Some("ls"))
        {
            return Some(format!("{name} publish is not allowed"));
        }
        if verb == "global"
            || (has_any(args, &["-g", "--global"])
                && matches!(
                    verb,
                    "install"
                        | "i"
                        | "add"
                        | "link"
                        | "uninstall"
                        | "remove"
                        | "rm"
                        | "update"
                        | "upgrade"
                        | "up"
                ))
        {
            return Some("global installs are not allowed".into());
        }
    }
    let reason = match name {
        "cargo" if verb == "install" => "cargo install is a global install and is not allowed",
        "brew"
            if matches!(
                verb,
                "install"
                    | "upgrade"
                    | "uninstall"
                    | "reinstall"
                    | "tap"
                    | "untap"
                    | "link"
                    | "unlink"
            ) =>
        {
            "brew changes the system and is not allowed"
        }
        "apt" | "apt-get" | "dnf" | "yum" | "pacman" | "apk" | "zypper" | "snap" | "choco"
        | "winget" | "scoop" => "system package managers are not allowed",
        "pipx" => "pipx is a global install and is not allowed",
        "omp" | "momo"
            if matches!(
                verb,
                "config"
                    | "login"
                    | "logout"
                    | "auth"
                    | "accounts"
                    | "account"
                    | "setup"
                    | "update"
                    | "plugin"
                    | "plugins"
                    | "install"
                    | "uninstall"
                    | "mcp"
                    | "providers"
                    | "provider"
            ) =>
        {
            return Some(format!(
                "omp {verb} changes account, provider or app settings"
            ));
        }
        _ => return None,
    };
    Some(reason.into())
}

pub(super) fn command(name: &str, argv: &[String], scope: &Scope, cwd: &str) -> Option<String> {
    match name {
        "git" => git(argv, scope, cwd),
        "gh" => gh(argv, scope, cwd),
        _ => package_or_settings(name, &argv[1..]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(line: &str, release_scope: bool) -> Option<String> {
        let scope = Scope {
            root: "/work".into(),
            release_scope,
            child: false,
            remote: "upstream".into(),
            default_branch: "dev".into(),
            paths: true,
        };
        let argv: Vec<_> = line.split_whitespace().map(str::to_owned).collect();
        command(&argv[0], &argv, &scope, "/work")
    }

    #[test]
    fn release_push_checks_every_ref_after_the_named_remote() {
        for line in [
            "git push --push-option ci.skip upstream HEAD:refs/heads/dev",
            "git push -o opt upstream refs/tags/v1.0:refs/tags/v2.0 HEAD:dev",
            "git push --follow-tags upstream",
            "git push -- upstream tag v1.0",
        ] {
            assert_eq!(check(line, true), None, "{line}");
            assert!(check(line, false).is_some(), "{line}");
        }
        for (line, reason) in [
            (
                "git push upstream v1.0 +v2.0",
                "a +refspec is a force push and is never allowed",
            ),
            (
                "git push upstream v1.0 :branch",
                "pushing an empty source deletes a remote ref and is never allowed",
            ),
            (
                "git push --prune upstream v1",
                "git push --prune is never allowed",
            ),
            (
                "git push upstream",
                "a release push needs an explicit refspec (HEAD:<default branch> or a version tag)",
            ),
            (
                "git push upstream refs/tags/v1:other",
                "a release may only push HEAD:dev (fast-forward) or a version tag, not \"refs/tags/v1:other\"",
            ),
            (
                "git push origin HEAD:dev",
                "only the configured remote \"upstream\" may be pushed to (by name, not by URL)",
            ),
        ] {
            assert_eq!(check(line, true).as_deref(), Some(reason), "{line}");
        }
    }

    #[test]
    fn global_git_flags_are_consumed_before_the_subcommand() {
        for line in [
            "git --namespace n --config-env=safe.key=value -C $PWD restore --staged file",
            "git -C nested -C .. branch -vv",
            "git config --show-origin key value",
        ] {
            assert_eq!(check(line, false), None, "{line}");
        }
        for (line, reason) in [
            (
                "git -c Alias.read=status --work-tree=x status",
                "git --git-dir/--work-tree reaches outside the worktree",
            ),
            (
                "git -c Alias.read=status -C .. status",
                "git -C points outside your worktree",
            ),
            (
                "git -c Alias.read=status status",
                "git -c Alias.read would change aliases, hooks, remotes or credentials",
            ),
            (
                "git --exec-path path branch -qD",
                "deleting, renaming or force-moving a branch is never allowed",
            ),
            (
                "git --super-prefix path restore --staged -W file",
                "git restore would overwrite changes",
            ),
        ] {
            assert_eq!(check(line, false).as_deref(), Some(reason), "{line}");
        }
    }

    #[test]
    fn github_queries_and_artifact_destinations() {
        for line in [
            "gh -R org/repo issue list",
            "gh api -Xget path",
            "gh api path --method=GET",
            "gh run download --dir=artifacts",
        ] {
            assert_eq!(check(line, false), None, "{line}");
        }
        for (line, reason) in [
            ("gh api -X PUT path", "gh api writes are not allowed"),
            ("gh api path --input=data", "gh api writes are not allowed"),
            (
                "gh run download --dir=",
                "gh run download needs -D <dir> inside your worktree",
            ),
            (
                "gh run download -D /elsewhere",
                "\"/elsewhere\" is outside your worktree",
            ),
        ] {
            assert_eq!(check(line, true).as_deref(), Some(reason), "{line}");
        }
        assert_eq!(check("gh run rerun --failed", true), None);
        assert!(check("gh run rerun", true).is_some());
    }

    #[test]
    fn publish_install_and_settings_checks_keep_their_precedence() {
        for (line, reason) in [
            (
                "cargo --verbose publish --publish=always",
                "cargo publish publishes artifacts and is not allowed",
            ),
            (
                "builder -p onTagOrDraft",
                "--publish always publishes artifacts and is not allowed",
            ),
            ("corepack npm publish", "corepack publish is not allowed"),
            ("yarn global add tool", "global installs are not allowed"),
            (
                "brew unlink pkg",
                "brew changes the system and is not allowed",
            ),
            (
                "momo --json providers",
                "omp providers changes account, provider or app settings",
            ),
        ] {
            assert_eq!(check(line, true).as_deref(), Some(reason), "{line}");
        }
        for line in [
            "npm dist-tag ls",
            "brew list",
            "cargo test",
            "momo repo list",
            "builder --publish=never",
        ] {
            assert_eq!(check(line, false), None, "{line}");
        }
    }
}
