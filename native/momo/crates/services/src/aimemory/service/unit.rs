//! ai-memory's per-user service as the operating system sees it: the launchd LaunchAgent (macOS) or the HKCU `Run`
//! logon entry (Windows) that `ai-memory setup` installs. Momo removes only this unit, never an agent's wiring.
//! The staged service host owns its Windows process identity checks. `ours` (the unit runs a binary
//! Momo staged, `<tools>/ai-memory/…`, or the one in use) tells a unit `setup` may repoint from one that runs
//! someone else's ai-memory, which Momo removes before installing its own: only Momo's own build serves.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

use super::Boxed;
use super::terminal::{read_text, within_path};
use super::text::first_field;
use crate::fs::order::{is_js_space, js_trim};

pub const LAUNCHD_LABEL: &str = "com.github.akitaonrails.ai-memory";
const RUN_KEY: &str = "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_VALUE: &str = "ai-memory";
/// Also covers the service host's ten-second cooperative stop.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(15);

/// What the OS holds of ai-memory's service.
#[derive(Debug, serde::Deserialize)]
pub struct ServiceUnit {
    /// ai-memory's unit exists for this user.
    pub installed: bool,
    /// ...and runs a binary Momo staged.
    pub ours: bool,
    /// Keep the full query result, including the registry value type. Only a local inspection supplies it.
    #[serde(skip)]
    logon: Option<String>,
}

impl ServiceUnit {
    /// A staged executable can also have been registered by another profile. Check the
    /// data folder even when setup would repoint the registration without removing it.
    pub fn check_folder(&self, data_dir: Option<&str>) -> Result<(), String> {
        if let Some(output) = &self.logon {
            let dir = data_dir.ok_or("Memory service data folder is unknown.")?;
            if !logon_matches(output, Path::new(dir)) {
                return Err(
                    "The memory service logon entry does not identify this data folder.".into(),
                );
            }
        }
        Ok(())
    }

    /// A dormant registration for this folder can be updated in place by setup.
    /// A missing host record is never permission to delete a Run value.
    pub fn dormant_logon(&self, data_dir: Option<&str>) -> bool {
        self.logon.is_some()
            && data_dir.is_some_and(|dir| {
                std::fs::symlink_metadata(Path::new(dir).join("service-host.json"))
                    .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
            })
    }
}

/// One command's exit code and stdout; a command that cannot start or runs past its time is a failure (code 1).
pub struct Exit {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Runs `file` with `args` (no shell, no console window), the environment `env` or the core's own, for at most
/// `timeout`. A failure is a result, never an error, as `execFile`'s callback read it.
pub async fn run_file(
    file: &str,
    args: &[&str],
    env: Option<&serde_json::Map<String, Value>>,
    timeout: Duration,
) -> Exit {
    let mut command = tokio::process::Command::new(file);
    command
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    if let Some(env) = env {
        command.env_clear();
        for (name, value) in env {
            if let Some(value) = value.as_str() {
                command.env(name, value);
            }
        }
    }
    let failed = |stderr: String| Exit {
        code: 1,
        stdout: String::new(),
        stderr,
    };
    let Ok(child) = crate::sys::spawn_background(&mut command) else {
        return failed(String::new());
    };
    match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Ok(Ok(output)) => Exit {
            code: output.status.code().unwrap_or(1),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        },
        _ => failed(String::new()),
    }
}

/// The program of a command line: the quoted first token, else the text up to the first space.
pub fn command_program(line: &str) -> String {
    let lead = line.trim_start_matches(is_js_space);
    if let Some(rest) = lead.strip_prefix('"')
        && let Some(end) = rest.find('"')
    {
        return rest[..end].to_owned();
    }
    first_field(line).to_owned()
}

/// `/^\s*ai-memory\s+REG_(EXPAND_)?SZ\s/i`, and where the value starts after `\s+`.
fn entry_value(row: &str) -> Option<(&'static str, &str)> {
    let rest = row.trim_start_matches(is_js_space);
    let name = rest.get(..RUN_VALUE.len())?;
    if !name.eq_ignore_ascii_case(RUN_VALUE) {
        return None;
    }
    let rest = &rest[RUN_VALUE.len()..];
    let spaced = rest.trim_start_matches(is_js_space);
    if spaced.len() == rest.len() {
        return None;
    }
    let kind = ["REG_EXPAND_SZ", "REG_SZ"].into_iter().find(|kind| {
        spaced
            .get(..kind.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(kind))
    })?;
    let rest = &spaced[kind.len()..];
    rest.starts_with(is_js_space)
        .then(|| (kind, rest.trim_start_matches(is_js_space)))
}

/// The entry's command line from `reg query` (`    ai-memory    REG_SZ    "C:\…\ai-memory.exe" service-host`).
pub fn run_entry_command(output: &str) -> Option<String> {
    super::text::lines(output)
        .find_map(entry_value)
        .map(|(_, value)| js_trim(value).to_owned())
}

/// Read one path as quoted by ai-memory's render_windows. A closing quote
/// must terminate the argument, and trailing backslashes have been doubled.
fn quoted_path(input: &str) -> Option<(&Path, &str)> {
    let (path, rest) = input.strip_prefix('"')?.split_once('"')?;
    let slashes = path.len() - path.trim_end_matches('\\').len();
    if !slashes.is_multiple_of(2) {
        return None;
    }
    let path = Path::new(&path[..path.len() - slashes / 2]);
    let rest = rest.strip_prefix(' ')?;
    path.is_absolute().then_some((path, rest))
}

/// The CLI canonicalizes its data directory but writes the Run value without
/// the Windows verbatim prefix. Compare the existing directories, so short
/// names and drive/UNC spellings identify the same folder.
fn logon_matches(output: &str, dir: &Path) -> bool {
    let mut lines = super::text::lines(output).filter(|line| !line.trim().is_empty());
    // setup writes REG_SZ. An expandable string could resolve to a different path at logon.
    let Some(("REG_SZ", command)) = lines.find_map(entry_value) else {
        return false;
    };
    if lines.next().is_some() || command.contains('\u{fffd}') || !dir.is_absolute() {
        return false;
    }
    let Some((exe, args)) = quoted_path(command) else {
        return false;
    };
    if !exe
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("ai-memory.exe"))
    {
        return false;
    }
    let registered = if args == "service-host" {
        // Early logon entries used the CLI's default local data folder.
        let Some(local) = std::env::var_os("LOCALAPPDATA") else {
            return false;
        };
        PathBuf::from(local).join("ai-memory")
    } else {
        let Some((folder, rest)) = args.strip_prefix("--data-dir ").and_then(quoted_path) else {
            return false;
        };
        let role = match rest.strip_prefix("--config ") {
            Some(config) => quoted_path(config).map(|(_, role)| role),
            None => Some(rest),
        };
        if role != Some("service-host") {
            return false;
        }
        folder.to_owned()
    };
    matches!((registered.canonicalize(), dir.canonicalize()), (Ok(left), Ok(right)) if left == right)
}

/// How `launchctl`, `reg` and `taskkill` run: on the system, or a test's recorder.
pub type Exec = Arc<dyn Fn(&str, &[&str]) -> Boxed<'static, Exit> + Send + Sync>;

/// The system's commands, each bounded by `COMMAND_TIMEOUT`.
pub fn system() -> Exec {
    Arc::new(|file, args| {
        let file = file.to_owned();
        let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
        Box::pin(async move {
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            run_file(&file, &args, None, COMMAND_TIMEOUT).await
        })
    })
}

enum Kind {
    TestPid(PathBuf),
    Launchd { plist: PathBuf, uid: u32 },
    Logon,
}

/// Where the unit lives and how it is inspected and removed.
pub struct Unit {
    kind: Kind,
    exec: Exec,
}

impl Unit {
    async fn logon_value(&self) -> Option<String> {
        let exit = (self.exec)("reg", &["query", RUN_KEY, "/v", RUN_VALUE]).await;
        (exit.code == 0).then_some(exit.stdout)
    }

    pub fn test_pid(file: PathBuf) -> Unit {
        Unit {
            kind: Kind::TestPid(file),
            exec: system(),
        }
    }

    pub fn launchd(home: &Path, uid: u32, exec: Exec) -> Unit {
        let plist = home
            .join("Library")
            .join("LaunchAgents")
            .join(format!("{LAUNCHD_LABEL}.plist"));
        Unit {
            kind: Kind::Launchd { plist, uid },
            exec,
        }
    }

    pub fn logon(exec: Exec) -> Unit {
        Unit {
            kind: Kind::Logon,
            exec,
        }
    }

    /// `owned`: paths whose binaries Momo runs; a unit running one is Momo's.
    pub async fn inspect(&self, owned: &[String]) -> ServiceUnit {
        match &self.kind {
            Kind::TestPid(path) => {
                let installed = read_text(path).is_some_and(|s| !s.trim().is_empty());
                ServiceUnit {
                    installed,
                    ours: installed,
                    logon: None,
                }
            }
            Kind::Launchd { plist, .. } => match read_text(plist) {
                None => ServiceUnit {
                    installed: false,
                    ours: false,
                    logon: None,
                },
                Some(text) => ServiceUnit {
                    installed: true,
                    ours: owned.iter().any(|path| text.contains(path.as_str())),
                    logon: None,
                },
            },
            Kind::Logon => {
                let logon = self.logon_value().await;
                let ours = logon
                    .as_deref()
                    .and_then(run_entry_command)
                    .is_some_and(|command| {
                        let program = command_program(&command);
                        owned.iter().any(|path| within_path(&program, path))
                    });
                ServiceUnit {
                    installed: logon.is_some(),
                    ours,
                    logon,
                }
            }
        }
    }

    /// Stop the server and remove the unit (it comes back with the next `setup`). `data_dir`: ai-memory's data folder,
    /// whose `service-host.json` names the supervisor and server the logon entry started.
    pub async fn remove(
        &self,
        observed: &ServiceUnit,
        data_dir: Option<&str>,
        binary: Option<&str>,
    ) -> Result<(), String> {
        match &self.kind {
            Kind::TestPid(path) => {
                if let Some(pid) = read_text(path)
                    .and_then(|text| text.trim().parse::<u32>().ok())
                    .filter(|p| *p > 0)
                {
                    #[cfg(unix)]
                    momo_base::sys::signal(pid, false);
                    #[cfg(windows)]
                    (self.exec)("taskkill", &["/PID", &pid.to_string(), "/F"]).await;
                }
                let _ = std::fs::remove_file(path);
            }
            Kind::Launchd { plist, uid } => {
                let target = format!("gui/{uid}/{LAUNCHD_LABEL}");
                (self.exec)("launchctl", &["bootout", &target]).await;
                let _ = std::fs::remove_file(plist);
            }
            Kind::Logon => {
                observed.check_folder(data_dir)?;
                let entry = observed
                    .logon
                    .as_deref()
                    .ok_or("Memory service logon entry was not inspected.")?;
                let dir = data_dir.ok_or("Memory service data folder is unknown.")?;
                let bin = binary
                    .filter(|bin| Path::new(bin).is_absolute())
                    .ok_or("Memory service executable is unavailable.")?;
                if !std::fs::symlink_metadata(Path::new(dir).join("service-host.json"))
                    .is_ok_and(|meta| meta.is_file())
                {
                    return Err("The memory service host record is unavailable.".into());
                }
                const CHANGED: &str = "The memory service logon entry changed.";
                if self.logon_value().await.as_deref() != Some(entry) {
                    return Err(CHANGED.into());
                }
                if (self.exec)(bin, &["--data-dir", dir, "service-host", "--stop"])
                    .await
                    .code
                    != 0
                {
                    return Err("The memory service could not be safely stopped.".into());
                }
                // A different installation may have repointed the global value during the stop.
                if self.logon_value().await.as_deref() != Some(entry) {
                    return Err(CHANGED.into());
                }
                if (self.exec)("reg", &["delete", RUN_KEY, "/v", RUN_VALUE, "/f"])
                    .await
                    .code
                    != 0
                {
                    return Err("The memory service logon entry could not be removed.".into());
                }
            }
        }
        Ok(())
    }
}
