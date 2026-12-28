//! Exercise the command Claude runs, including its blocking exit and model-visible reason.
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

fn hook(root: &Path, cwd: &Path, tool: &str, input: serde_json::Value) -> std::process::Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_momo"))
        .arg("bot-write-hook")
        .env("MOMO_BOT_WRITE_ROOT", root)
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    write!(
        child.stdin.take().unwrap(),
        "{}",
        serde_json::json!({"cwd":cwd,"tool_name":tool,"tool_input":input})
    )
    .unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn coordinator_checks_the_real_target_before_permission() {
    let temp = std::env::temp_dir().join(format!("momo-bot-write-hook-{}", std::process::id()));
    let root = temp.join("bot");
    std::fs::create_dir_all(&root).unwrap();
    for tool in ["Edit", "Write"] {
        assert!(
            hook(
                &root,
                &root,
                tool,
                serde_json::json!({"file_path":"skills/local/SKILL.md"})
            )
            .status
            .success()
        );
        for (cwd, path) in [(&root, "../project/src"), (&temp, "project/src")] {
            let blocked = hook(&root, cwd, tool, serde_json::json!({"file_path":path}));
            assert_eq!(blocked.status.code(), Some(2));
            assert!(
                String::from_utf8_lossy(&blocked.stderr)
                    .contains("momo_item으로 등록하고 momo_session_open")
            );
        }
    }
    assert!(
        hook(
            &root,
            &root,
            "Read",
            serde_json::json!({"file_path":"../project"})
        )
        .status
        .success()
    );
    std::fs::write(temp.join("project.txt"), "original").unwrap();
    std::fs::hard_link(temp.join("project.txt"), root.join("alias")).unwrap();
    assert_eq!(
        hook(
            &root,
            &root,
            "Edit",
            serde_json::json!({"file_path":"alias"})
        )
        .status
        .code(),
        Some(2)
    );
    for command in [
        "momo repo list --on 맥북 && momo sessions --scope app",
        r#""${MOMO_CLI_COMMAND:-momo}" bot item list"#,
        r#""${MOMO_CLI_COMMAND:-momo}" bot item list | head -40"#,
        r#"ls /tmp && "${MOMO_CLI_COMMAND:-momo}" bot item list | head -40"#,
        "momo bot list --on 맥북",
        r#""${MOMO_CLI_COMMAND:-momo}" bot list --on "Mac Book" | head -40"#,
        r#"& $env:MOMO_CLI_COMMAND bot list --on=Mini --json"#,
        r#""%MOMO_CLI_COMMAND%" bot list --on Mini"#,
        "momo skills get momo",
        "ls",
        "git status -sb && git log -n3 --oneline | head -2",
        "git diff --stat && git show --stat && git worktree list",
        "gh run list --limit 5 && gh release view && gh pr view 12 --json state",
        "grep -n query notes | rg query | wc -l && df -h && ps -ef | tail -5",
        "git -C ../repo status --short && git -C ../repo log -1",
    ] {
        assert!(
            hook(&root, &root, "Bash", serde_json::json!({"command":command}))
                .status
                .success(),
            "{command}"
        );
    }
    for cmd in [
        "git status && touch file",
        "git diff --output=file",
        "gh run rerun 1",
        "gh release delete tag",
        "momo repo list --on 맥북; touch file",
        "momo bot list --on",
        "momo bot item list --on Mini",
        "momo bot work list --on Mini",
        "momo bot list --on Mini --model other",
        "momo bot list --on Mini && momo bot pause Ada",
        "momo bot list --on Mini | tee file",
        "momo bot list --on Mini; touch file",
        "momo bot list --on \"$(touch file)\"",
        r#"& $env:MOMO_CLI_COMMAND bot list --on 'Mini; touch file'"#,
        r#""%MOMO_CLI_COMMAND%" bot list --on "Mini%TEMP%""#,
        #[cfg(windows)]
        r#""%MOMO_CLI_COMMAND%" bot list --on 'Mac Book'"#,
        r#"momo bot list --on "Mini\name""#,
        "momo bot list --on `touch file`",
        "momo bot list --on Mini > file",
        "momo bot item list | head -40\nls /tmp",
        r#"ls "$MOMO_SCRATCH_DIR" && "${MOMO_CLI_COMMAND:-momo}" bot item list | head -40"#,
        "momo sessions --scope app > file",
        "git status || cat notes",
        "git log | git branch -d feature",
        "git branch -D feature",
        "git branch -d dev",
        "git branch -d main",
        "git worktree remove --force ../dirty",
        "rg --pre=external-tool needle",
        "head -n3 &&",
        "momo sessions\ngit status",
    ] {
        assert_eq!(
            hook(&root, &root, "Bash", serde_json::json!({"command":cmd}))
                .status
                .code(),
            Some(2),
            "{cmd}"
        );
    }
    for tool in ["Bash", "mcp__filesystem__write_file"] {
        assert_eq!(
            hook(
                &root,
                &root,
                tool,
                serde_json::json!({"command":"run-build", "path":"../project"})
            )
            .status
            .code(),
            Some(2)
        );
    }
    // Git itself permits a clean detached checkout and untracked ignored files to be
    // removed without --force. Exercise the guard without removing any checkout.
    let primary = temp.join("primary");
    std::fs::create_dir(&primary).unwrap();
    let git = |cwd: &Path, args: &[&str]| {
        let mut cmd = Command::new("git");
        for (name, _) in
            std::env::vars_os().filter(|(k, _)| k.to_string_lossy().starts_with("GIT_"))
        {
            cmd.env_remove(name);
        }
        assert!(
            cmd.arg("-C")
                .arg(cwd)
                .args([
                    "-c",
                    "user.name=Test",
                    "-c",
                    "user.email=test@example.invalid",
                    "-c",
                    "commit.gpgSign=false"
                ])
                .args(args)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env(
                    "GIT_CONFIG_GLOBAL",
                    if cfg!(windows) { "NUL" } else { "/dev/null" }
                )
                .status()
                .unwrap()
                .success(),
            "{args:?}"
        );
    };
    git(&primary, &["init", "-q", "-b", "main"]);
    std::fs::write(primary.join(".gitignore"), "*.ignored\n").unwrap();
    git(&primary, &["add", ".gitignore"]);
    git(&primary, &["commit", "-qm", "base"]);
    git(&primary, &["worktree", "add", "-qb", "merged", "../merged"]);
    git(
        &primary,
        &["worktree", "add", "-q", "--detach", "../detached"],
    );
    let check = |input| hook(&root, &root, "Bash", input).status.success();
    let cleanup =
        "git -C ../primary worktree remove ../merged && git -C ../primary branch -d merged";
    assert!(check(serde_json::json!({"command":cleanup})));
    assert!(!check(serde_json::json!({"command":cleanup,"cwd":primary})));
    assert!(!check(
        serde_json::json!({"command":"git -C ../primary worktree remove ../detached"})
    ));
    let ignored = temp.join("merged").join("only.ignored");
    std::fs::write(&ignored, "local only").unwrap();
    assert!(!check(serde_json::json!({"command":cleanup})));
    std::fs::remove_file(ignored).unwrap();
    git(
        &temp.join("merged"),
        &["commit", "--allow-empty", "-qm", "unmerged"],
    );
    assert!(!check(
        serde_json::json!({"command":"git -C ../primary branch -d merged"})
    ));
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&temp, root.join("linked")).unwrap();
        assert_eq!(
            hook(
                &root,
                &root,
                "Write",
                serde_json::json!({"file_path":"linked/project"})
            )
            .status
            .code(),
            Some(2)
        );
    }
    std::fs::remove_dir_all(temp).unwrap();
}
