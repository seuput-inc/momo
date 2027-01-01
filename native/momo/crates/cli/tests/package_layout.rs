//! The release helper must work without a running app, a compiler or Bun.
use std::{path::Path, process::Command};

#[test]
fn inspect_both_layouts_offline() {
    for (app, resources, executable) in [
        (
            "한글 이름.ApP",
            "Contents/Resources",
            "Contents/MacOS/momo-shell",
        ),
        ("📦.app-copy", "resources", "Momo.exe"),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_momo"))
            .args(["package-layout", app])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let root = Path::new(app);
        // Push each component so the expected separators are native on Windows too.
        let expected = |name: &str| {
            name.split('/')
                .fold(root.to_owned(), |p, part| p.join(part))
        };
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap(),
            serde_json::json!({
                "resources": expected(resources),
                "executable": expected(executable),
            })
        );
    }
}

#[test]
fn missing_or_extra_roots_fail_locally() {
    for args in [vec![], vec!["a", "b"]] {
        let output = Command::new(env!("CARGO_BIN_EXE_momo"))
            .arg("package-layout")
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
    }
}
