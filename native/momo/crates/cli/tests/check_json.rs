//! A local command asked for `--json` refuses in the one envelope every `momo` command prints on stdout, with its
//! usual exit: a usage error (2) and a store it cannot read (1). Through the built binary, on every platform.

use std::path::PathBuf;
use std::process::{Command, Output};

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("momo-check-json-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn momo(dir: &PathBuf, args: &[&str], store: &PathBuf) -> Output {
    Command::new(env!("CARGO_BIN_EXE_momo"))
        .args(args)
        .current_dir(dir)
        .env("MOMO_HEAVY_DIR", dir.join("heavy"))
        .env("MOMO_CHECKS_DIR", store)
        .env_remove("MOMO_CHECK_RUN")
        .env_remove("MOMO_HEAVY_HELD")
        .output()
        .unwrap()
}

fn envelope(out: &Output) -> serde_json::Value {
    let text = String::from_utf8_lossy(&out.stdout);
    serde_json::from_str(text.trim()).unwrap_or_else(|e| panic!("{e}: {text:?}"))
}

#[test]
fn a_local_json_form_refuses_in_the_one_envelope_and_keeps_its_exit() {
    let dir = temp("refusals");
    let store = dir.join("store");
    for args in [
        &["check", "status", "--json", "--typo"][..],
        &["heavy", "status", "--json", "--typo"][..],
    ] {
        let out = momo(&dir, args, &store);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        let shown = envelope(&out);
        assert_eq!(shown["ok"], false);
        assert_eq!(shown["error"]["code"], "usage");
        assert_eq!(shown["error"]["reason"], "bad_arguments");
        assert!(
            shown["error"]["message"]
                .as_str()
                .unwrap()
                .contains("--typo")
        );
        assert_eq!(shown["error"]["nextSteps"][0]["argv"][1], "help", "{shown}");
    }
    // A store that cannot be opened (a file where its folder should be).
    let blocked = dir.join("not-a-folder");
    std::fs::write(&blocked, "").unwrap();
    let out = momo(&dir, &["check", "status", "--json"], &blocked);
    assert_eq!(out.status.code(), Some(1));
    let shown = envelope(&out);
    assert_eq!(shown["error"]["code"], "failed");
    assert_eq!(shown["error"]["reason"], "check_store_unreadable");
    // Without --json the same refusals print no JSON, only the message.
    let out = momo(&dir, &["check", "status", "--typo"], &store);
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--typo"));
    let _ = std::fs::remove_dir_all(&dir);
}
