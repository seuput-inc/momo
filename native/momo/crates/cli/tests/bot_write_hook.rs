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
    for command in ["momo repo list --on desk", "momo skills get momo", "ls"] {
        assert!(
            hook(&root, &root, "Bash", serde_json::json!({"command":command}))
                .status
                .success()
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
