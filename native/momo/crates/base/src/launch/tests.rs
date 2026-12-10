//! What `src/main/spawn.test.ts` held (launcher names, the PATH lookup, the cmd.exe quoting), on the one module, and
//! the hub kind main asks.

use std::path::Path;

use serde_json::{Value, json};
use tempfile::TempDir;

use super::*;

/// A folder holding a `#!/bin/sh` file for each of `names` (executable on POSIX).
fn fake_bin(names: &[&str]) -> TempDir {
    let dir = tempfile::Builder::new()
        .prefix("momo-launch-")
        .tempdir()
        .unwrap();
    for name in names {
        let file = dir.path().join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    dir
}

fn s(path: impl AsRef<Path>) -> String {
    path.as_ref().to_string_lossy().into_owned()
}

fn ask(method: &str, params: Value) -> Value {
    let raw = RawValue::from_string(params.to_string()).unwrap();
    match call(1, method, &raw) {
        Outcome::Now(Ok(value)) => value,
        Outcome::Now(Err(fault)) => panic!("{method} failed: {fault:?}"),
        Outcome::Later(_) => panic!("{method} answers at once"),
    }
}

#[test]
fn looks_a_tool_up_by_its_launcher_names_never_the_bare_name_on_windows() {
    assert_eq!(launcher_names("codex", "win32"), ["codex.exe", "codex.cmd"]);
    assert_eq!(launcher_names("codex", "darwin"), ["codex"]);
    assert_eq!(launcher_names("codex", "other"), ["codex"]);
    assert_eq!(executable_name("bun", "win32"), "bun.exe");
    assert_eq!(executable_name("bun", "linux"), "bun");
    let bin = fake_bin(&["codex", "codex.cmd"]);
    let path = s(bin.path());
    let none = Base::default();
    assert_eq!(
        find_on_path(
            &launcher_names("codex", "win32"),
            &path,
            "win32",
            &[],
            &[],
            &none
        ),
        Some(s(bin.path().join("codex.cmd")))
    );
    std::fs::create_dir(bin.path().join("dir.exe")).unwrap();
    assert_eq!(
        find_on_path(&["dir.exe".into()], &path, "win32", &[], &[], &none),
        None
    );
}

#[cfg(unix)]
#[test]
fn a_posix_lookup_needs_the_execute_bit_then_tries_extra_and_skips_excluded() {
    use std::os::unix::fs::PermissionsExt;
    let first = fake_bin(&["bun"]);
    let second = fake_bin(&["bun"]);
    let plain = first.path().join("plain");
    std::fs::write(&plain, "").unwrap();
    std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o644)).unwrap();
    let path = format!("{}:{}", s(first.path()), s(second.path()));
    let none = Base::default();
    let names = ["bun".to_owned()];
    assert_eq!(
        find_on_path(&names, &path, "darwin", &[], &[], &none),
        Some(s(first.path().join("bun")))
    );
    let excluded = [s(first.path().join("bun"))];
    assert_eq!(
        find_on_path(&names, &path, "darwin", &[], &excluded, &none),
        Some(s(second.path().join("bun")))
    );
    assert_eq!(
        find_on_path(
            &["plain".into()],
            &s(first.path()),
            "darwin",
            &[],
            &[],
            &none
        ),
        None
    );
    let extra = [s(&plain), s(second.path().join("bun"))];
    assert_eq!(
        find_on_path(&["nothing".into()], "", "darwin", &extra, &[], &none),
        Some(s(second.path().join("bun")))
    );
}

#[test]
fn quotes_a_windows_shim_and_its_arguments_for_cmd_exe_and_nothing_else() {
    assert!(needs_shell("C:\\x\\NPM.CMD", "win32"));
    assert!(needs_shell("C:\\x\\run.bat", "win32"));
    assert!(!needs_shell("C:\\x\\omp.exe", "win32"));
    assert!(!needs_shell("/x/npm.cmd", "darwin"));
    assert_eq!(
        launch(
            "C:\\a b\\npm.cmd",
            &["say \"hi\"".into(), "x".into()],
            "win32"
        ),
        Launch {
            file: "\"C:\\a b\\npm.cmd\"".into(),
            args: vec!["\"say \"\"hi\"\"\"".into(), "\"x\"".into()],
            shell: true,
        }
    );
    let args = vec!["say \"hi\"".to_owned()];
    assert_eq!(
        launch("/a b/omp", &args, "darwin"),
        Launch {
            file: "/a b/omp".into(),
            args,
            shell: false,
        }
    );
}

#[test]
fn a_relative_path_entry_resolves_against_main_s_directories_not_the_core_s() {
    let main = fake_bin(&["tools/codex.cmd"]);
    let tools = main.path().join("tools");
    let base = Base {
        cwd: s(main.path()),
        drives: BTreeMap::new(),
    };
    let names = launcher_names("codex", "win32");
    assert_eq!(
        find_on_path(&names, "tools", "win32", &[], &[], &base),
        Some(s(tools.join("codex.cmd")))
    );
    // The same relative entry from the core's own directory finds nothing there.
    assert_ne!(std::env::current_dir().unwrap(), main.path());
    assert_eq!(
        find_on_path(&names, "tools", "win32", &[], &[], &Base::default()),
        None
    );
}

#[cfg(windows)]
#[test]
fn path_resolve_in_main_on_windows() {
    let base = Base {
        cwd: "C:\\work".into(),
        drives: BTreeMap::from([("=D:".into(), "D:\\proj".into())]),
    };
    for (dir, want) in [
        ("C:\\bin", "C:\\bin"),
        ("bin", "C:\\work\\bin"),
        ("c:bin", "C:\\work\\bin"),
        ("D:bin", "D:\\proj\\bin"),
        ("E:bin", "E:\\bin"),
        ("\\bin", "C:\\bin"),
        ("\\\\srv\\share\\bin", "\\\\srv\\share\\bin"),
    ] {
        assert_eq!(resolve_against(dir, &base, true), want, "{dir}");
    }
    assert_eq!(drive_base("d:", &base), "D:\\proj");
}

#[cfg(unix)]
#[test]
fn path_resolve_in_main_on_posix() {
    let base = Base {
        cwd: "/home/a".into(),
        drives: BTreeMap::new(),
    };
    assert_eq!(resolve_against("/usr/bin", &base, false), "/usr/bin");
    assert_eq!(resolve_against("bin", &base, false), "/home/a/bin");
}

#[test]
fn main_asks_the_hub_kind_for_a_launch_a_lookup_and_names() {
    assert_eq!(
        ask(
            "spec",
            json!({"bin": "C:\\n\\npm.cmd", "args": ["a b"], "platform": "win32"})
        ),
        json!({"file": "\"C:\\n\\npm.cmd\"", "args": ["\"a b\""], "shell": true})
    );
    assert_eq!(
        ask("spec", json!({"bin": "/bin/omp", "platform": "darwin"})),
        json!({"file": "/bin/omp", "args": [], "shell": false})
    );
    assert_eq!(
        ask(
            "names",
            json!({"name": "omp", "platform": "win32", "launcher": true})
        ),
        json!(["omp.exe", "omp.cmd"])
    );
    assert_eq!(
        ask("names", json!({"name": "gh", "platform": "win32"})),
        json!(["gh.exe"])
    );
    let bin = fake_bin(&["tools/omp.cmd"]);
    assert_eq!(
        ask(
            "find",
            json!({
                "names": ["omp.exe", "omp.cmd"],
                "pathEnv": "tools",
                "platform": "win32",
                "cwd": s(bin.path()),
            })
        ),
        json!(s(bin.path().join("tools").join("omp.cmd")))
    );
    assert_eq!(
        ask(
            "find",
            json!({"names": ["omp"], "pathEnv": "", "platform": "darwin", "cwd": "/"})
        ),
        Value::Null
    );
    let found = s(bin.path().join("tools").join("omp.cmd"));
    assert_eq!(
        ask(
            "executable",
            json!({"files": [s(bin.path()), found, s(bin.path().join("none"))], "platform": "win32"})
        ),
        json!([found])
    );
    let raw = RawValue::from_string("{}".into()).unwrap();
    assert!(matches!(call(1, "spec", &raw), Outcome::Now(Err(_))));
    assert!(matches!(call(1, "other", &raw), Outcome::Now(Err(_))));
}
