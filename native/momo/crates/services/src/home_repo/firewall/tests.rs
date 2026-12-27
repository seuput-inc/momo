use std::fs;
use std::path::Path;

use momo_base::fs::disk::test_symlink;
use momo_base::server::Fault;
use tempfile::tempdir;

use super::*;

fn sanitize(text: &str) -> Option<String> {
    let mut redactor = Redactor::default();
    redactor.observe(text).ok()?;
    redactor.sanitize(text)
}

#[test]
fn only_portable_document_paths_and_the_root_ignore_file() {
    for path in [
        ".gitignore",
        "AGENTS.md",
        "index.md",
        "design notes/인증/보안.MD",
        "v1.2/β.md",
    ] {
        assert_eq!(validate_path(path), Ok(()), "{path}");
    }
    for path in [
        "",
        ".",
        "..",
        ".md",
        "a.md/",
        "a/../b.md",
        "./a.md",
        "a//b.md",
        "/x.md",
        "x/./b.md",
        r"..\doc.md",
        "C:doc.md",
        r"\\server\doc.md",
        "folder /note.md",
        "folder./note.md",
        "NUL.md",
        "COM¹.md",
        "lpt1 /x.md",
        "aux.txt/a.md",
        "x.md:stream.md",
        "GIT~1/config.md",
        "sub/MOMO~1/queue.md",
        "x\u{200e}.md",
        "x\u{202e}dm.exe.md",
        "name\0.md",
        "name\n.md",
        ".git/refs/main.md",
        ".GIT/hooks/test.md",
        ".momo/inbox.md",
        "nested/.gitignore",
        ".hidden.md",
        ".obsidian/theme.md",
        "inbox.sqlite",
        "index.sqlite-wal",
        "x.tmp",
        "index.json",
        "cache/db",
        "readme.txt",
        "script.sh",
        ".env",
    ] {
        assert_eq!(validate_path(path), Err(Error::InvalidPath), "{path:?}");
    }
}

#[test]
fn blocks_credentials_and_internal_fields_before_they_reach_markdown_or_git() {
    for unsafe_text in [
        "Authorization: Basic example",
        "X-Api-Key: fake",
        "Bearer fake",
        r#"{"client_secret":"example"}"#,
        "private_key:\n  example",
        "to\u{200b}ken = example",
        "ＡＰＩ＿ＫＥＹ＝example",
        "https://example:fake@example.invalid/test",
        "redis://:example@cache.invalid",
        "https://sample-user@example.invalid",
        "https://user%3Aexample%40host.invalid",
        "https://example.invalid?api%5Fkey=example",
        "-----BEGIN OPENSSH PRIVATE KEY-----\nexample",
        "-----BEGIN PGP PRIVATE KEY BLOCK-----",
        "-----END RSA PRIVATE KEY-----",
        "session_id: example",
        "deviceId=example",
        "작업 번호: 123",
        "item_number: 42",
        "searchScore: 0.92",
        "embedding: [0,1]",
        "momo://session/example",
        "---\nmomo:\n  draft: example\n---",
        "<momo-agent-message from='test'>",
    ] {
        assert_eq!(validate_text(unsafe_text), Err(Error::SecretDetected));
        let markdown = format!("# 회고\n\n{unsafe_text}\n");
        assert_eq!(
            validate_file("test.md", markdown.as_bytes()),
            Err(Reason::Secret.at("test.md"))
        );
    }
    for prefix in [
        "sk-",
        "ghp_",
        "github_pat_",
        "glpat-",
        "xoxb-",
        "ASIA",
        "AKIA",
        "AIza",
        "npm_",
    ] {
        let token = format!("{prefix}{}", "X".repeat(32));
        assert_eq!(
            validate_text(&token),
            Err(Error::SecretDetected),
            "{prefix}"
        );
        assert_eq!(
            validate_path(&format!("notes/{token}.md")),
            Err(Error::SecretDetected)
        );
    }
    assert_eq!(
        validate_text("Git authentication\nNever record tokens, API keys or private keys."),
        Ok(())
    );
    assert_eq!(
        validate_text("# Momo: dependency notes\nlibrary@1.2.3"),
        Ok(())
    );
}

#[test]
fn contact_or_identifying_details_are_not_automatic_knowledge() {
    for value in [
        "contact+test@example.invalid",
        "010-0000-0000",
        "+82 10 0000 0000",
        "(212) 555-0100",
        "+1 (212) 555-0100",
        "000101-1000000",
        "000-00-0000",
        "0000 0000 0000 0000",
        "0000000000000000",
        "/Users/example/history",
        "Profile: /Users/example",
        "/home/example",
        "Run /home/example/src/setup",
        "file:///Users/example",
        r"C:\Users\Example\history",
        r"C:\Users\Example",
        r"C:\Users\Example Person\history",
        r#"{"path":"C:\\Users\\Example\\history"}"#,
    ] {
        assert_eq!(validate_text(value), Err(Error::SecretDetected));
    }
    assert_eq!(
        validate_text("updated: 2026-12-27\n[[노트#v1.2|링크]]"),
        Ok(())
    );
    assert_eq!(validate_path("projects/users/overview.md"), Ok(()));
    assert_eq!(validate_path("projects/home/overview.md"), Ok(()));
    assert_eq!(validate_text("https://example.invalid/users/list"), Ok(()));
}

#[test]
fn sanitized_text_preserves_portable_prose_and_relative_paths() {
    let original = "---\r\npinned: true\r\ncustom: ①\r\n---\r\n# 개발\r\n[[노트]]\r\n";
    assert_eq!(sanitize(original).as_deref(), Some(original));
    let input = concat!(
        "Open /Users/example/project and /home/fixture/src/lib.rs.\n",
        "In /home/example run cargo test.\n",
        "In \"/Users/Example Person\" run cargo test.\n",
        "In /Users/Example Person/my-app run cargo test.\n",
        "In C:\\Users\\Example Person\\my-app\\src, run cargo test.\n",
        "See file:///Users/example/bin/tool\n",
        "session_id: fixture-value\n",
        "momo:\n  request: fixture-value\n  lane: fixture-value\n",
        "<momo-worker>\nfixture-value\n</momo-worker>\n",
        "Run \x1b[32mcargo\x1b[0m\u{200b} check.\0\n",
    );
    let safe = sanitize(input).unwrap();
    assert_eq!(
        safe,
        concat!(
            "Open <home>/project and <home>/src/lib.rs.\n",
            "In <home> run cargo test.\n",
            "In \"<home>\" run cargo test.\n",
            "In <home>/my-app run cargo test.\n",
            "In <home>/my-app/src, run cargo test.\n",
            "See <home>/bin/tool\n",
            "Run cargo check.\n",
        )
    );
    assert_eq!(validate_text(&safe), Ok(()));
    assert_eq!(sanitize(&safe).as_deref(), Some(safe.as_str()));
}

#[test]
fn sanitized_text_discards_complete_secret_and_personal_lines_before_admission() {
    for secret in [
        "API_KEY=fixture-value",
        "ａｐｉ＿ｋｅｙ＝fixture-value",
        "to\u{200b}ken = fixture-value",
        "pass%77ord%3Afixture-value",
        "pass%00word=fixture-value",
        "pass&#119;ord: fixture-value",
        "api%255fkey=fixture-value",
        "access_token =\r\n  fixture-value",
        "Authorization:\n\nBearer fixture-value",
        "Authorization: Basic\n  fixture-value",
        "account_key\n=\nfixture-value",
        "export API_KEY=\\\n  fixture-value\\\n  more-fixture-value",
        "Authorization: Bearer fixture\\\r\nvalue",
        "Bearer fixture\\\nvalue",
        "password: \"first\nfixture-value\nmore\"",
        "secret: 'first\nfixture-value\nmore'",
        "secret: \x60first\nfixture-value\nmore\x60",
        "private_key:\n  \"first\nfixture-value\nmore\"",
        "private_key: |\n  fixture-value\n  more-fixture-value",
        "-----BEGIN OPENSSH PRIVATE KEY-----\nfixture-value\n-----END OPENSSH PRIVATE KEY-----",
        "-----begin pgp private key block-----\nfixture-value\n-----end pgp private key block-----",
        "-----BEGIN%20PRIVATE%20KEY-----\nfixture-value\n-----END%20PRIVATE%20KEY-----",
        "https://sample:fixture-value@sample.invalid/notes",
        "fixture-value@example.invalid",
        "010-0000-0000",
        "ghp_fixture_abcdefghijk",
        "sk-fixture-abcdefghijk",
    ] {
        assert_eq!(
            validate_text(secret),
            Err(Error::SecretDetected),
            "{secret}"
        );
        assert_eq!(sanitize(secret), None, "{secret}");
        let input = format!("Reset the index.\n{secret}\nRun cargo test.");
        let expected = "Reset the index.\nRun cargo test.";
        assert_eq!(sanitize(&input).as_deref(), Some(expected), "{secret}");
    }
    let orphan = "sensitive-tail\n-----END PRIVATE KEY-----\nRun cargo test.";
    assert_eq!(sanitize(orphan).as_deref(), Some("Run cargo test."));
    let clipped = "Run cargo test.\n-----BEGIN PRIVATE KEY-----\nfixture-value\nmore";
    assert_eq!(sanitize(clipped).as_deref(), Some("Run cargo test.\n"));
    assert_eq!(sanitize(" \n---\nAPI_KEY=fixture-value\n---\n"), None);
    assert_eq!(sanitize("```text\nAPI_KEY=fixture-value\n```"), None);
    assert_eq!(sanitize("/home/example"), None);
    assert_eq!(sanitize("token: \"first\nfixture-value"), None);
    assert_eq!(sanitize("\x1bAPI_KEY=fixture-value"), None);
    assert_eq!(sanitize("API_\x1b[31mKEY=fixture-value"), None);
    assert_eq!(
        sanitize("token=\n-----BEGIN PRIVATE KEY-----\nfixture-value"),
        None
    );
}

#[test]
fn credential_echoes_are_also_private_outside_the_original_assignment() {
    for declaration in [
        "API_KEY=fixture-secret-value",
        "API_\x1b[31mKEY=fixture-secret-value",
        "deploy --token fixture-secret-value",
        "login --password 'fixture-secret-value'",
        "pass%77ord=fixture-secret-value",
        "Authorization: Bearer fixture-secret-value",
        "Authorization: Basic fixture-secret-value",
        "https://sample:fixture-secret-value@sample.invalid/notes",
        r#"{"client_secret":"fixture-secret-value"}"#,
    ] {
        let mut redactor = Redactor::default();
        redactor.observe(declaration).unwrap();
        for echo in [
            "see fixture-secret-value.",
            "copy: 'fixture-secret-value'",
            "echo fixture%2Dsecret-value",
        ] {
            assert_eq!(redactor.sanitize(echo), None, "{declaration}");
        }
        assert_eq!(
            redactor
                .sanitize("Delete the cache.\nEcho: fixture-secret-value\nTry again.")
                .as_deref(),
            Some("Delete the cache.\nTry again.")
        );
    }
}

#[test]
fn oversized_logs_are_cut_only_at_safe_line_boundaries() {
    let log = "진단 ".repeat(FILE_LIMIT / 6);
    let input = format!("Run cargo test.\n{log}\npassword=fixture-value");
    assert_eq!(sanitize(&input).as_deref(), Some("Run cargo test.\n"));
    let key =
        format!("-----BEGIN PRIVATE KEY-----\n{log}\nfixture-value\n-----END PRIVATE KEY-----");
    assert_eq!(sanitize(&key), None);
    let input = "Review the output.\n".repeat(FILE_LIMIT / 10);
    let safe = sanitize(&input).unwrap();
    assert!(safe.ends_with("output.\n"));
    assert!(safe.len() <= FILE_LIMIT);
    assert_eq!(validate_text(&safe), Ok(()));
    // A cut through a key must never produce a suffix without its marker.
    let input = format!(
        "Use the prepared index.\n-----BEGIN PRIVATE KEY-----\n{}",
        "fixture-value\n".repeat(BATCH_LIMIT / 12)
    );
    assert_eq!(
        sanitize(&input).as_deref(),
        Some("Use the prepared index.\n")
    );
}

#[test]
fn limits_are_inclusive_byte_counts_and_binary_never_becomes_text() {
    let mut text = "한 ".repeat(FILE_LIMIT / 4);
    assert_eq!(text.len(), FILE_LIMIT);
    assert_eq!(validate_file("x.md", text.as_bytes()), Ok(()));
    text.push('!');
    assert_eq!(
        validate_file("x.md", text.as_bytes()),
        Err(Reason::TooLarge.at("x.md"))
    );
    assert_eq!(validate_batch(BATCH_LIMIT), Ok(()));
    assert_eq!(validate_batch(BATCH_LIMIT + 1), Err(Error::TooLarge));
    assert_eq!(validate_batch(usize::MAX), Err(Error::TooLarge));
    for bytes in [b"\0".as_slice(), b"hello\x1b[0m", b"\xff", b"\x7f"] {
        assert_eq!(
            validate_file("x.md", bytes),
            Err(Reason::InvalidText.at("x.md"))
        );
    }
}

#[test]
fn reads_and_mutations_check_the_actual_file_on_disk() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let path = root.join("test.md");
    for (content, refusal) in [
        (b"password=example".to_vec(), Reason::Secret),
        (vec![0], Reason::InvalidText),
        (vec![b' '; FILE_LIMIT + 1], Reason::TooLarge),
    ] {
        fs::write(&path, &content).unwrap();
        assert_eq!(read(root, "test.md"), Err(refusal.at("test.md")));
        for change in [Some("new"), None] {
            assert_eq!(
                write(root, "test.md", Some(&blob(&content)), change),
                Err(refusal.at("test.md"))
            );
            assert_eq!(fs::read(&path).unwrap(), content);
        }
    }
    assert_eq!(
        write(root, "new/note.md", None, Some("password=example")),
        Err(Reason::Secret.at("new/note.md"))
    );
    assert!(!root.join("new").exists());
}

#[test]
fn no_follow_applies_to_the_root_directories_leaves_and_discovery() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("clone");
    let outside = dir.path().join("other");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&outside).unwrap();
    let file = outside.join("private.md");
    fs::write(&file, "private").unwrap();
    if !test_symlink(&outside, &root.join("link")) {
        return;
    }
    refuses_link(&root, "link/private.md", "link/private.md");
    refuses_link(&root.join("link/"), "private.md", "");
    assert_eq!(
        write(&root, "link/new/note.md", None, Some("text")),
        Err(Reason::Symlink.at("link/new/note.md"))
    );
    assert!(!outside.join("new").exists());
    let other = dir.path().join("second");
    fs::create_dir(&other).unwrap();
    assert!(test_symlink(&file, &other.join("note.md")));
    refuses_link(&other, "note.md", "note.md");
    assert_eq!(fs::read_to_string(file).unwrap(), "private");
}

fn refuses_link(root: &Path, path: &str, expected: &str) {
    let reason = files(root).unwrap_err();
    assert_eq!(reason.code(), "invalid_path");
    assert_eq!(
        serde_json::json!(reason.blocked())["files"][0]["reason"],
        "symlink"
    );
    assert_eq!(read(root, path), Err(Reason::Symlink.at(expected)));
    for change in [Some("new"), None] {
        assert_eq!(
            write(root, path, Some(&blob(b"private")), change),
            Err(Reason::Symlink.at(expected))
        );
    }
}

#[cfg(windows)]
#[test]
fn junctions_are_links_even_without_symlink_privileges() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("clone");
    let outside = dir.path().join("other");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("private.md"), "private").unwrap();
    momo_base::sys::junction(&outside, &root.join("link")).unwrap();
    refuses_link(&root, "link/private.md", "link/private.md");
    assert_eq!(
        fs::read_to_string(outside.join("private.md")).unwrap(),
        "private"
    );
}

#[test]
fn discovery_never_hides_unapproved_files_or_a_second_git_directory() {
    for path in [
        "notes/r.tmp",
        ".momo/cache.md",
        "nested/.git/metadata",
        ".git",
    ] {
        let dir = tempdir().unwrap();
        let file = dir.path().join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, "text").unwrap();
        let error = files(dir.path()).unwrap_err();
        assert_eq!(error.code(), "invalid_path");
        assert!(error.blocked().is_some());
    }
}

#[test]
fn opening_a_vault_is_safe_but_editor_state_never_reaches_git() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("index.md"), "# Knowledge").unwrap();
    fs::write(root.join(".gitignore"), "*\n").unwrap();
    for folder in [".obsidian", ".idea", ".vscode"] {
        fs::create_dir(root.join(folder)).unwrap();
        fs::write(root.join(folder).join("private.md"), "local").unwrap();
    }
    for name in [".DS_Store", "Thumbs.db"] {
        fs::write(root.join(name), [0]).unwrap();
    }
    assert_eq!(files(root).unwrap(), [".gitignore", "index.md"]);
    let error = staged_files(root).unwrap_err();
    assert_eq!(error.code(), "invalid_path");
    assert_eq!(serde_json::json!(error.blocked())["total"], 5);
    assert_eq!(
        read(root, ".obsidian/private.md"),
        Err(Reason::Hidden.at(".obsidian/private.md"))
    );
    fs::write(root.join("queue.sqlite"), []).unwrap();
    assert_eq!(files(root), Err(Reason::NotMarkdown.at("queue.sqlite")));
}

#[cfg(unix)]
#[test]
fn a_replaced_parent_is_not_followed_even_with_matching_contents() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("clone");
    let outside = dir.path().join("other");
    fs::create_dir_all(root.join("docs")).unwrap();
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("file.md"), "original").unwrap();
    fs::write(root.join("docs/file.md"), "original").unwrap();
    let write = files::write_with(
        &root,
        "docs/file.md",
        Some(&blob(b"original")),
        Some("changed"),
        |file, _, _, _, current| {
            assert!(current());
            let folder = file.parent().unwrap();
            fs::rename(folder, folder.with_file_name("saved")).unwrap();
            let outside = folder.parent().unwrap().with_file_name("other");
            assert!(test_symlink(&outside, folder));
            Ok(current())
        },
    );
    assert_eq!(write, Err(Error::RevisionConflict));
    assert_eq!(
        fs::read_to_string(outside.join("file.md")).unwrap(),
        "original"
    );
    assert_eq!(
        fs::read_to_string(root.join("saved/file.md")).unwrap(),
        "original"
    );
}

#[test]
fn other_hard_links_never_expose_or_separate_external_files() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("clone");
    let file = dir.path().join("private");
    fs::create_dir(&root).unwrap();
    fs::write(&file, "private").unwrap();
    fs::hard_link(&file, root.join("note.md")).unwrap();
    assert_eq!(read(&root, "note.md"), Err(Reason::Hardlink.at("note.md")));
    assert_eq!(
        write(&root, "note.md", Some(&blob(b"private")), None),
        Err(Reason::Hardlink.at("note.md"))
    );
    assert_eq!(fs::read_to_string(file).unwrap(), "private");
}

#[cfg(unix)]
#[test]
fn executable_and_special_files_are_refused_before_opening() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempdir().unwrap();
    let root = dir.path();
    let file = root.join("runnable.md");
    fs::write(&file, "text").unwrap();
    fs::set_permissions(file, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(
        read(root, "runnable.md"),
        Err(Reason::Unsupported.at("runnable.md"))
    );
    assert_eq!(files(root), Err(Reason::Unsupported.at("runnable.md")));
    assert!(
        std::process::Command::new("mkfifo")
            .arg(root.join("pipe.md"))
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(
        read(root, "pipe.md"),
        Err(Reason::Unsupported.at("pipe.md"))
    );
}

#[test]
fn owner_cas_keeps_unknown_fields_and_crlf_and_reports_a_stale_delete() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join(".git")).unwrap();
    fs::write(root.join(".git/config"), "local").unwrap();
    write(root, ".gitignore", None, Some("*.sqlite\n")).unwrap();
    let path = "notes/주제.md";
    let original = "---\r\nunknown: 1\r\n---\r\n# 주제\r\n";
    assert_eq!(blob(b"hello\n"), "ce013625030ba8dba906f756967f9e9ca394464a");
    assert_eq!(read(root, path), Ok(None));
    write(root, path, None, Some(original)).unwrap();
    assert_eq!(read(root, path).unwrap().as_deref(), Some(original));
    assert_eq!(files(root).unwrap(), [".gitignore", path]);
    assert_eq!(
        write(root, path, None, Some("fourth")),
        Err(Error::RevisionConflict)
    );
    let expected = blob(original.as_bytes());
    write(root, path, Some(&expected), Some("new")).unwrap();
    assert_eq!(
        write(root, path, Some(&expected), None),
        Err(Error::RevisionConflict)
    );
    assert_eq!(read(root, path).unwrap().as_deref(), Some("new"));
    write(root, path, Some(&blob(b"new")), None).unwrap();
    assert_eq!(files(root).unwrap(), [".gitignore"]);
}

#[test]
fn retries_recheck_external_changes_and_no_replace_creation() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let path = "doc.md";
    let file = root.join(path);
    let first = files::write_with(
        root,
        path,
        None,
        Some("first"),
        |dest, data, mode, dir_mode, guard| {
            // Open the destination in the window after the last check, before commit.
            let ok = momo_base::disk::tree::write_atomic_if(dest, data, mode, dir_mode, guard)?;
            fs::write(dest.parent().unwrap().join("doc.md"), "external").unwrap();
            Ok(ok)
        },
    );
    assert_eq!(first, Err(Error::RevisionConflict));
    assert_eq!(files(root).unwrap(), [path]);
    let expected = blob(b"external");
    let second = files::write_with(
        root,
        path,
        Some(&expected),
        Some("second"),
        |dest, _, _, _, guard| {
            assert!(guard());
            fs::write(dest, "edited again").unwrap();
            Ok(guard())
        },
    );
    assert_eq!(second, Err(Error::RevisionConflict));
    assert_eq!(fs::read_to_string(&file).unwrap(), "edited again");
    let full = files::write_with(
        root,
        path,
        Some(&blob(b"edited again")),
        Some("third"),
        |_, _, _, _, _| Err(Fault::new("io", "ENOSPC: no space")),
    );
    assert_eq!(full, Err(Error::DiskFull));
    assert_eq!(fs::read_to_string(&file).unwrap(), "edited again");
    assert_eq!(files(root).unwrap(), [path]);
}

#[test]
fn patch_budget_covers_multiple_files_without_relaxing_content_checks() {
    let line = "+An ordinary line.\n";
    let patch = line.repeat(FILE_LIMIT / line.len() + 1);
    assert_eq!(validate_text(&patch), Err(Error::TooLarge));
    assert_eq!(validate_patch(&patch), Ok(()));
    assert_eq!(
        validate_patch(&format!("{patch}+Bearer example")),
        Err(Error::SecretDetected)
    );
    assert_eq!(validate_patch(&patch.repeat(4)), Err(Error::TooLarge));
}

#[test]
fn only_safe_relative_paths_and_categories_leave_the_firewall() {
    use serde_json::json;

    for (text, reason) in [
        ("API_KEY=fixture-value", "secret"),
        ("Profile: /Users/fixture-value/private", "private_path"),
        (r#"C:\Users\fixture-value\Desktop"#, "private_path"),
        ("fixture-value@example.invalid", "personal"),
        ("pass%77ord%3Dfixture-value", "secret"),
        ("\u{0}fixture-value", "invalid_text"),
    ] {
        let error = validate_file("회의 기록/요약.md", text.as_bytes()).unwrap_err();
        assert_eq!(
            json!(error.blocked()),
            json!({"total":1,"files":[{"path":"회의 기록/요약.md","reason":reason}]})
        );
        assert_eq!(json!(error), error.code());
        assert!(!format!("{error:?}").contains("fixture-value"));
    }
    for path in [
        "ghp_abcdefghijklmnop.txt",
        "private/fixture-value@example.invalid.md",
        "private/to\u{200b}ken=fixture-value.md",
        "private/ＡＰＩ＿ＫＥＹ＝fixture-value.md",
        "private/token%3Dfixture-value.txt",
        "/Users/fixture-value/Documents/note.md",
        "USERS/fixture-value/Documents/note.md",
        "home/fixture-value/private.md",
        r"C:\Users\fixture-value\Desktop\note.md",
        "../fixture-value/escape.md",
        "notes/\u{202e}private.md",
        "notes/line\nend.md",
        "notes/line\u{2028}end.md",
    ] {
        // Size/mode checks can refuse before path validation, too.
        let error = Reason::TooLarge.at(path);
        assert_eq!(
            json!(error.blocked()),
            json!({"total":1,"files":[{"path":"…","reason":"too_large"}]})
        );
        assert!(!format!("{error:?}").contains("fixture-value"));
    }
}
