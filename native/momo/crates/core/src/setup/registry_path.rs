use std::collections::BTreeMap;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use tokio::process::Command;

use super::runtime::{EXEC_FILE_MAX_BUFFER, read_pipe};
use crate::fs::order::{is_js_space, js_trim};
use crate::run::Runner;

const MACHINE: &str = r"HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Environment";
const USER: &str = r"HKCU\Environment";

struct Launch {
    cwd: String,
    env: BTreeMap<String, String>,
}

/// Both keys' values as one list of parts, `;` between them.
fn joined_parts(outputs: &[Option<String>; 2]) -> Vec<Part<'_>> {
    let mut parts = Vec::new();
    for value in outputs.iter().flatten() {
        if !parts.is_empty() {
            parts.push(Part::Text(";"));
        }
        path_parts(value, &mut parts);
    }
    parts
}

/// The registry's machine and user PATH with each `%NAME%` read from `env` (whatever its case; a name `env` lacks
/// stays `%NAME%`), joined by `;` as main joined the parts; empty when reg.exe answers neither. The core's own spawn
/// environment merges it after an install and at most once a minute (`tools/env.rs`).
pub(crate) async fn resolved(cwd: &str, env: &BTreeMap<String, String>) -> String {
    let launch = Launch {
        cwd: cwd.to_owned(),
        env: env.clone(),
    };
    let lookup = |name: &str| {
        env.iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.clone())
    };
    let outputs = read_paths(&launch).await;
    joined_parts(&outputs)
        .iter()
        .map(|part| match part {
            Part::Text(text) => (*text).to_owned(),
            Part::Variable { name } => lookup(name).unwrap_or_else(|| format!("%{name}%")),
        })
        .collect()
}

/// The PATH values of the machine and the user key, each `None` when its query failed or held none.
async fn read_paths(launch: &Launch) -> [Option<String>; 2] {
    #[cfg(windows)]
    let resolved = {
        let env = |key: &str| {
            launch
                .env
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(key))
                .map(|(_, v)| v.as_str())
        };
        let Some(bin) = crate::windows_executable::find(
            Path::new(&launch.cwd),
            env("PATH").unwrap_or(""),
            env("NoDefaultCurrentDirectoryInExePath").is_none(),
            &["reg.exe", "reg.exe.com", "reg.exe.exe"],
        ) else {
            return [None, None];
        };
        bin
    };
    #[cfg(windows)]
    let bin = resolved.as_path();
    #[cfg(not(windows))]
    let bin = Path::new("reg.exe");
    let (machine, user) = tokio::join!(query(bin, MACHINE, launch), query(bin, USER, launch));
    [machine, user].map(|output| output.as_deref().and_then(path_value).map(str::to_owned))
}

async fn query(bin: &Path, key: &str, launch: &Launch) -> Option<String> {
    let mut cmd = Command::new(bin);
    cmd.args(["query", key, "/v", "Path"])
        .current_dir(&launch.cwd)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    Runner::apply_environment(&launch.env, &mut cmd);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let mut child = cmd.spawn().ok()?;
    let stdout = child.stdout.take()?;
    let stderr = child.stderr.take()?;
    let read = async {
        tokio::try_join!(
            child.wait(),
            read_pipe(stdout, EXEC_FILE_MAX_BUFFER),
            read_pipe(stderr, EXEC_FILE_MAX_BUFFER)
        )
    };
    let result = tokio::select! {
        result = read => result.ok(),
        () = tokio::time::sleep(Duration::from_secs(10)) => None,
    };
    match result {
        Some((status, out, _)) if status.success() => Some(match String::from_utf8(out) {
            Ok(text) => text,
            Err(error) => String::from_utf8_lossy(error.as_bytes()).into_owned(),
        }),
        Some(_) => None,
        None => {
            let _ = child.kill().await;
            None
        }
    }
}

fn path_value(output: &str) -> Option<&str> {
    output.lines().find_map(|line| {
        if !line.starts_with(is_js_space) {
            return None;
        }
        let (name, rest) = line
            .trim_start_matches(is_js_space)
            .split_once(is_js_space)?;
        let (kind, value) = rest
            .trim_start_matches(is_js_space)
            .split_once(is_js_space)?;
        let value = value.trim_start_matches(is_js_space);
        (name.eq_ignore_ascii_case("Path")
            && matches!(kind, "REG_SZ" | "REG_EXPAND_SZ")
            && !value.contains(['\r', '\u{2028}', '\u{2029}']))
        .then(|| js_trim(value))
    })
}

/// A piece of a registry PATH: text, or a `%NAME%` reference [`resolved`] binds.
enum Part<'a> {
    Text(&'a str),
    Variable { name: &'a str },
}

fn path_parts<'a>(value: &'a str, parts: &mut Vec<Part<'a>>) {
    let mut text = value;
    let mut scan = value;
    while let Some((_, name)) = scan.split_once('%') {
        let Some(end) = name.find(['%', ';']) else {
            break;
        };
        let tail = &name[end..];
        if let Some(rest) = tail.strip_prefix(';') {
            scan = rest;
            continue;
        }
        if end == 0 {
            scan = tail;
            continue;
        }
        let literal = &text[..text.len() - name.len() - 1];
        if !literal.is_empty() {
            parts.push(Part::Text(literal));
        }
        parts.push(Part::Variable { name: &name[..end] });
        text = &tail[1..];
        scan = text;
    }
    if !text.is_empty() {
        parts.push(Part::Text(text));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_values_captured_from_parse_reg_query_value() {
        for (output, value) in [
            (
                "\r\nHKEY_CURRENT_USER\\Environment\r\n    Path    REG_EXPAND_SZ    %USERPROFILE%\\.bun\\bin;C:\\Users\\a\\AppData\\Local\\Microsoft\\WindowsApps;\r\n",
                Some(r"%USERPROFILE%\.bun\bin;C:\Users\a\AppData\Local\Microsoft\WindowsApps;"),
            ),
            (
                "\r\nHKEY_LOCAL_MACHINE\\SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Environment\r\n    Path    REG_SZ    C:\\Windows\\system32;C:\\Program Files\\Git\\cmd\r\n",
                Some(r"C:\Windows\system32;C:\Program Files\Git\cmd"),
            ),
            (
                "\r\n\tpaTH\tREG_EXPAND_SZ\t  %rOoT%\\a b;%empty%;%missing%  \r\n",
                Some("%rOoT%\\a b;%empty%;%missing%"),
            ),
            (
                "ERROR: The system was unable to find the specified registry key or value.",
                None,
            ),
            (" Path REG_SZ   ", Some("")),
            ("Path REG_SZ x", None),
            (" Path reg_sz x", None),
            (
                " Path REG_DWORD number\n path REG_SZ first\n PATH REG_SZ second",
                Some("first"),
            ),
            (" Path REG_SZ", None),
            (" Path REG_SZ X\rY", None),
            ("\u{feff}pAth\u{a0}REG_SZ\u{a0}A \u{feff}", Some("A")),
            (" Path REG_SZ one\u{2028}two", None),
        ] {
            assert_eq!(path_value(output), value);
        }
    }

    #[test]
    fn percent_references_captured_from_expand_windows_env() {
        for (value, expanded) in [
            ("%ROOT%/%inner%;%Empty%;%absent%", "%inner%;X/Y;;%absent%"),
            ("%with space%;%%A%%;%A%%ROOT%", "S;%α%;α%inner%;X"),
            ("%a;b%/x", "%a;b%/x"),
            ("end%;%unfinished", "end%;%unfinished"),
            ("", ""),
            (" %unknown% ", " %unknown% "),
        ] {
            let mut parts = Vec::new();
            path_parts(value, &mut parts);
            let mut actual = String::new();
            for part in parts {
                match part {
                    Part::Text(text) => actual.push_str(text),
                    Part::Variable { name } => match name.to_lowercase().as_str() {
                        "root" => actual.push_str("%inner%;X"),
                        "inner" => actual.push('Y'),
                        "empty" => (),
                        "a" => actual.push('α'),
                        "with space" => actual.push('S'),
                        _ => actual.push_str(&format!("%{name}%")),
                    },
                }
            }
            assert_eq!(actual, expanded);
        }
    }

    /// The registry's machine then user PATH through reg.exe (a stand-in on PATH), each `%NAME%` bound in the given
    /// environment whatever its case; a failed query leaves its key out, no reg.exe leaves the PATH empty (was main's
    /// `refreshPath` test, `setup/paths.test.ts`).
    #[cfg(unix)]
    #[tokio::test]
    async fn reads_machine_then_user_and_binds_names_in_the_given_environment() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("momo-reg-path-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let reg = dir.join("reg.exe");
        std::fs::write(
            &reg,
            r#"#!/bin/sh
[ "$1" = query ] && [ "$3" = /v ] && [ "$4" = Path ] || exit 1
case "$2" in
'HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Environment')
  [ "$REG_RESULT" = exit ] && exit 1
  printf '    Path    REG_SZ    base/;C:\\Program Files\\Git\\cmd;%%empty%%\n' ;;
'HKCU\Environment')
  printf '  pAtH\tREG_EXPAND_SZ\t   %%SETUP_User%%\\.bun\\bin;%%NOPE%%\\x;  \n' ;;
*) exit 1 ;;
esac
"#,
        )
        .unwrap();
        std::fs::set_permissions(&reg, std::fs::Permissions::from_mode(0o755)).unwrap();
        let cwd = dir.to_string_lossy().into_owned();
        let env = |path: &str, result: &str| -> BTreeMap<String, String> {
            [
                ("PATH", path),
                ("REG_RESULT", result),
                ("SETUP_USER", r"C:\Users\First Last"),
                ("empty", ""),
            ]
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value.to_owned()))
            .collect()
        };
        let user = r"C:\Users\First Last\.bun\bin;%NOPE%\x;";
        assert_eq!(
            resolved(&cwd, &env(&cwd, "ok")).await,
            format!(r"base/;C:\Program Files\Git\cmd;;{user}")
        );
        assert_eq!(resolved(&cwd, &env(&cwd, "exit")).await, user);
        assert_eq!(resolved(&cwd, &env("/nowhere", "ok")).await, "");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
