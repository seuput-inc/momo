use std::fs;

use super::*;

struct Space {
    dir: PathBuf,
    root: PathBuf,
    store: PathBuf,
}

impl Drop for Space {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn space(name: &str) -> Space {
    let dir = std::env::temp_dir().join(format!("momo-core-format-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let root = dir.join("ws");
    fs::create_dir_all(root.join(".momo")).unwrap();
    fs::create_dir_all(root.join("tools")).unwrap();
    fs::write(root.join("README.md"), "# Title\n").unwrap();
    Space {
        store: dir.join("formatter-trust.json"),
        dir,
        root,
    }
}

/// A formatter script in the workspace's `tools/`, the program a config names for it.
fn script(space: &Space, name: &str, unix: &str, windows: &str) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = windows;
        let file = space.root.join("tools").join(format!("{name}.sh"));
        fs::write(&file, format!("#!/bin/sh\n{unix}\n")).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
        format!("./tools/{name}.sh")
    }
    #[cfg(windows)]
    {
        let _ = unix;
        let file = space.root.join("tools").join(format!("{name}.cmd"));
        fs::write(&file, format!("@echo off\r\n{windows}\r\n")).unwrap();
        format!("./tools/{name}.cmd")
    }
}

fn configure(space: &Space, command: &[&str]) -> String {
    let config = serde_json::json!({
        "formatters": [{ "extensions": [".md", "markdown"], "command": command }]
    });
    let bytes = serde_json::to_vec(&config).unwrap();
    fs::write(space.root.join(CONFIG), &bytes).unwrap();
    parse(&bytes).unwrap().digest
}

fn root(space: &Space) -> String {
    space.root.to_string_lossy().into_owned()
}

fn allow_now(space: &Space, digest: &str) {
    allow(TrustParams {
        store: space.store.clone(),
        root: root(space),
        digest: digest.to_owned(),
    })
    .unwrap();
}

fn env() -> BTreeMap<String, String> {
    std::env::vars().collect()
}

async fn format_file(
    space: &Space,
    file: &Path,
    digest: &str,
    input: &str,
    max_bytes: usize,
    timeout_ms: u64,
) -> Result<(Formatted, Vec<u8>), Fault> {
    format_text(
        RunParams {
            store: space.store.clone(),
            root: root(space),
            resolved: Some(file.to_string_lossy().into_owned()),
            digest: digest.to_owned(),
            env: env(),
            max_bytes,
        },
        input.as_bytes().to_vec(),
        Scope::detached(),
        timeout_ms,
    )
    .await
}

async fn format_readme(
    space: &Space,
    digest: &str,
    input: &str,
) -> Result<(Formatted, Vec<u8>), Fault> {
    format_file(
        space,
        &space.root.join("README.md"),
        digest,
        input,
        1 << 20,
        TIMEOUT_MS,
    )
    .await
}

#[test]
fn reads_only_the_schema() {
    let good = br#"{"formatters":[{"extensions":[".md"],"command":["prettier","--stdin-filepath","{file}"],"onSave":true}]}"#;
    let config = parse(good).unwrap();
    assert_eq!(config.entries[0].command[0], "prettier");
    assert!(config.entries[0].on_save);
    assert_ne!(
        config.digest,
        parse(&[good.as_slice(), b" "].concat()).unwrap().digest
    );
    for bad in [
        r#"{"formatters":[{"extensions":[".md"],"command":["x"],"shell":"sh -c"}]}"#,
        r#"{"formatters":[{"extensions":[".md"],"command":[]}]}"#,
        r#"{"formatters":[{"extensions":[".md"],"command":["  "]}]}"#,
        r#"{"formatters":[{"extensions":[],"command":["x"]}]}"#,
        r#"{"formatters":[{"extensions":["a/b"],"command":["x"]}]}"#,
        r#"{"formatters":[{"extensions":[".tar.gz"],"command":["x"]}]}"#,
        r#"{"formatters":{}}"#,
        "not json",
    ] {
        let fault = parse(bad.as_bytes())
            .err()
            .unwrap_or_else(|| panic!("{bad}"));
        assert_eq!(fault.code, "format_bad_config", "{bad}");
    }
}

#[test]
fn finds_the_formatter_by_extension_in_any_case() {
    let config = parse(br#"{"formatters":[{"extensions":["MD"],"command":["a"]},{"extensions":[".md",".txt"],"command":["b"]}]}"#).unwrap();
    assert_eq!(
        config.entry_for(Path::new("/w/Notes.Md")).unwrap().command[0],
        "a"
    );
    assert_eq!(
        config.entry_for(Path::new("/w/a.txt")).unwrap().command[0],
        "b"
    );
    assert!(config.entry_for(Path::new("/w/Makefile")).is_none());
    assert!(config.entry_for(Path::new("/w/a.rs")).is_none());
}

#[test]
fn inspect_names_the_command_and_whether_it_is_allowed() {
    let space = space("inspect");
    let params = |file: &str| InspectParams {
        store: space.store.clone(),
        root: root(&space),
        resolved: Some(space.root.join(file).to_string_lossy().into_owned()),
    };
    assert!(!inspected(params("README.md")).unwrap().configured);
    let digest = configure(&space, &["prettier", "--stdin-filepath", "{file}"]);
    let shown = inspected(params("README.md")).unwrap();
    assert_eq!(
        shown,
        Inspected {
            configured: true,
            command: Some(vec![
                "prettier".into(),
                "--stdin-filepath".into(),
                "{file}".into()
            ]),
            digest: Some(digest.clone()),
            trusted: false,
            on_save: false,
        }
    );
    assert!(!inspected(params("a.rs")).unwrap().configured);
    allow_now(&space, &digest);
    assert!(inspected(params("README.md")).unwrap().trusted);
    // An allowance is the workspace's, not every workspace's.
    let other = super::tests::space("inspect-other");
    let digest_other = configure(&other, &["prettier", "--stdin-filepath", "{file}"]);
    assert_eq!(digest_other, digest);
    let shown_other = inspected(InspectParams {
        store: space.store.clone(),
        root: root(&other),
        resolved: Some(other.root.join("README.md").to_string_lossy().into_owned()),
    })
    .unwrap();
    assert!(!shown_other.trusted);
}

#[tokio::test]
async fn a_repository_command_never_runs_before_it_is_allowed_nor_after_its_config_changed() {
    let space = space("trust");
    let marker = space.dir.join("ran");
    let marker_text = marker.to_string_lossy().into_owned();
    let program = script(
        &space,
        "fmt",
        &format!("echo ran > '{marker_text}'\ncat"),
        &format!("echo ran > \"{marker_text}\"\r\nmore"),
    );
    let digest = configure(&space, &[&program]);
    let refused = format_readme(&space, &digest, "a\n").await.err().unwrap();
    assert_eq!(refused.code, "format_untrusted");
    assert!(!marker.exists(), "an unapproved formatter ran");

    // An allowance for a config the person did not see is refused and records nothing.
    let wrong = allow(TrustParams {
        store: space.store.clone(),
        root: root(&space),
        digest: "0".repeat(64),
    })
    .err()
    .unwrap();
    assert_eq!(wrong.code, "format_changed");
    assert!(!space.store.exists());

    allow_now(&space, &digest);
    let (formatted, _) = format_readme(&space, &digest, "a\n").await.unwrap();
    assert_eq!(formatted.formatter, program);
    assert!(marker.exists());
    fs::remove_file(&marker).unwrap();

    // The repository changes its command: the old allowance no longer covers it.
    let changed_digest = configure(&space, &[&program, "--write"]);
    let stale = format_readme(&space, &digest, "a\n").await.err().unwrap();
    assert_eq!(stale.code, "format_changed");
    let untrusted = format_readme(&space, &changed_digest, "a\n")
        .await
        .err()
        .unwrap();
    assert_eq!(untrusted.code, "format_untrusted");
    assert!(
        !marker.exists(),
        "a changed formatter ran on the old allowance"
    );
}

#[tokio::test]
async fn formats_the_text_through_stdin_with_the_file_named_and_never_writes_the_file() {
    let space = space("stdin");
    let program = script(
        &space,
        "upper",
        "printf '%s|' \"$1\"; tr a-z A-Z",
        "echo %1\r\nmore",
    );
    let digest = configure(&space, &[&program, "{file}"]);
    allow_now(&space, &digest);
    let (formatted, text) = format_readme(&space, &digest, "hello\n").await.unwrap();
    assert!(formatted.changed);
    let text = String::from_utf8(text).unwrap();
    #[cfg(unix)]
    assert_eq!(text, "README.md|HELLO\n");
    #[cfg(windows)]
    {
        assert!(text.starts_with("README.md"), "{text:?}");
        assert!(text.contains("hello"), "{text:?}");
    }
    assert_eq!(
        fs::read_to_string(space.root.join("README.md")).unwrap(),
        "# Title\n"
    );
}

#[tokio::test]
async fn a_failing_formatter_fails_with_its_reason_and_changes_nothing() {
    let space = space("fail");
    fs::write(space.dir.join("bad.bin"), [0x66, 0xff, 0xfe, 0x0a]).unwrap();
    fs::write(space.dir.join("big.txt"), "a".repeat(5000)).unwrap();
    let bad = space.dir.join("bad.bin").to_string_lossy().into_owned();
    let big = space.dir.join("big.txt").to_string_lossy().into_owned();
    let cases: Vec<(&str, String, String, &str)> = vec![
        (
            "exit",
            "echo 'syntax error' >&2; exit 3".into(),
            "echo syntax error 1>&2\r\nexit /b 3".into(),
            "format_failed",
        ),
        (
            "utf8",
            format!("cat '{bad}'"),
            format!("type \"{bad}\""),
            "format_bad_output",
        ),
        (
            "empty",
            "exit 0".into(),
            "exit /b 0".into(),
            "format_bad_output",
        ),
        (
            "huge",
            format!("cat '{big}'"),
            format!("type \"{big}\""),
            "format_output_too_large",
        ),
        (
            "slow",
            "sleep 30".into(),
            "ping -n 30 127.0.0.1 >nul".into(),
            "format_timeout",
        ),
    ];
    for (name, unix, windows, code) in cases {
        let program = script(&space, name, &unix, &windows);
        let digest = configure(&space, &[&program]);
        allow_now(&space, &digest);
        let started = std::time::Instant::now();
        let fault = format_file(
            &space,
            &space.root.join("README.md"),
            &digest,
            "keep me\n",
            1000,
            1500,
        )
        .await
        .err()
        .unwrap_or_else(|| panic!("{name} succeeded"));
        assert_eq!(fault.code, code, "{name}: {}", fault.message);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "{name} hung"
        );
        if name == "exit" {
            assert!(fault.message.contains("syntax error"), "{}", fault.message);
        }
        assert_eq!(
            fs::read_to_string(space.root.join("README.md")).unwrap(),
            "# Title\n"
        );
    }
}

#[tokio::test]
async fn a_missing_program_and_text_past_the_cap_are_refused() {
    let space = space("spawn");
    let digest = configure(&space, &["momo-no-such-formatter-xyz"]);
    allow_now(&space, &digest);
    let fault = format_readme(&space, &digest, "a").await.err().unwrap();
    assert_eq!(fault.code, "format_spawn_failed");
    let large = format_file(
        &space,
        &space.root.join("README.md"),
        &digest,
        "abc",
        2,
        TIMEOUT_MS,
    )
    .await
    .err()
    .unwrap();
    assert_eq!(large.code, "format_output_too_large");
}

#[tokio::test]
async fn a_file_outside_the_workspace_is_refused() {
    let space = space("outside");
    let program = script(&space, "cat", "cat", "more");
    let digest = configure(&space, &[&program]);
    allow_now(&space, &digest);
    fs::write(space.dir.join("outside.md"), "x").unwrap();
    let fault = format_file(
        &space,
        &space.dir.join("outside.md"),
        &digest,
        "x",
        1 << 20,
        TIMEOUT_MS,
    )
    .await
    .err()
    .unwrap();
    assert_eq!(fault.code, "format_path_refused");
    let escaped = format_text(
        RunParams {
            store: space.store.clone(),
            root: root(&space),
            resolved: None,
            digest: digest.clone(),
            env: env(),
            max_bytes: 1 << 20,
        },
        b"x".to_vec(),
        Scope::detached(),
        TIMEOUT_MS,
    )
    .await
    .err()
    .unwrap();
    assert_eq!(escaped.code, "format_path_refused");
}

#[cfg(unix)]
#[tokio::test]
async fn a_link_is_refused_whether_file_or_config() {
    let space = space("links");
    let program = script(&space, "cat", "cat", "more");
    let digest = configure(&space, &[&program]);
    allow_now(&space, &digest);
    std::os::unix::fs::symlink(space.root.join("README.md"), space.root.join("link.md")).unwrap();
    let fault = format_file(
        &space,
        &space.root.join("link.md"),
        &digest,
        "x",
        1 << 20,
        TIMEOUT_MS,
    )
    .await
    .err()
    .unwrap();
    assert_eq!(fault.code, "format_path_refused");

    let real = space.dir.join("elsewhere.json");
    fs::rename(space.root.join(CONFIG), &real).unwrap();
    std::os::unix::fs::symlink(&real, space.root.join(CONFIG)).unwrap();
    let fault = format_readme(&space, &digest, "x").await.err().unwrap();
    assert_eq!(fault.code, "format_bad_config");
}

#[test]
fn the_trust_file_keeps_the_newest_workspaces() {
    let space = space("prune");
    for index in 0..(MAX_TRUSTED + 3) {
        record_trust(&space.store, &format!("/w{index}"), "d").unwrap();
    }
    let kept = read_trust(&space.store);
    assert_eq!(kept.roots.len(), MAX_TRUSTED);
    assert!(kept.roots.contains_key(&format!("/w{}", MAX_TRUSTED + 2)));
}

#[tokio::test]
async fn a_program_above_the_workspace_is_never_run() {
    let space = space("above");
    let digest = configure(&space, &["../tools/fmt"]);
    allow_now(&space, &digest);
    let fault = format_readme(&space, &digest, "a").await.err().unwrap();
    assert_eq!(fault.code, "format_spawn_failed");
}
