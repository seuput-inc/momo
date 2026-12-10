//! Finding and starting a command-line tool the way each platform runs it: the one implementation of what was
//! `src/main/spawn.ts` (`findOnPath`, `launcherNames`, `executableName`, `spawnCommand`/`spawnArgs`/`needsShell`). The
//! core's tool updaters and setup use it directly (`crates/core/src/tools/spawn.rs`); main asks the hub's `launch`
//! kind (`spec`, `find`, `names`, `executable`), whose rules hold nothing.
//!
//! Windows starts a native `.exe` directly but a `.cmd`/`.bat` shim (npm's, the fake omp's) only through cmd.exe, and
//! the bare `<bin>` npm writes beside a shim is a POSIX shell script it cannot start. `platform` is node's
//! `process.platform` (`"darwin"`, `"win32"`, `"linux"`) or machine setup's `"other"`: anything but `"win32"` looks
//! tools up like POSIX.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use crate::hub::{Kind, Outcome, params};

fn win32(platform: &str) -> bool {
    platform == "win32"
}

/// Windows `.cmd`/`.bat` shims only run through cmd.exe.
pub fn needs_shell(bin: &str, platform: &str) -> bool {
    let lower = bin.to_ascii_lowercase();
    win32(platform) && (lower.ends_with(".cmd") || lower.ends_with(".bat"))
}

/// The spawn command for `bin`. A shell spawn joins command and argv into one cmd.exe line unquoted, so a shim under
/// `C:\Users\First Last\...` would split at the space; it is quoted there.
pub fn spawn_command(bin: &str, platform: &str) -> String {
    if needs_shell(bin, platform) {
        format!("\"{bin}\"")
    } else {
        bin.to_owned()
    }
}

/// cmd.exe re-parses a shell spawn's command line, so each argument is quoted there (a `"` doubled); argv goes
/// verbatim everywhere else.
pub fn spawn_args(bin: &str, args: &[String], platform: &str) -> Vec<String> {
    if needs_shell(bin, platform) {
        args.iter()
            .map(|arg| format!("\"{}\"", arg.replace('"', "\"\"")))
            .collect()
    } else {
        args.to_vec()
    }
}

/// A native tool's file name: `<name>.exe` on Windows, the bare name elsewhere.
pub fn executable_name(name: &str, platform: &str) -> String {
    if win32(platform) {
        format!("{name}.exe")
    } else {
        name.to_owned()
    }
}

/// The names a tool that may be a native binary or an npm shim is looked up by: on Windows `<name>.exe`, then
/// `<name>.cmd` (never the bare name, a POSIX shell script there); the bare name elsewhere.
pub fn launcher_names(name: &str, platform: &str) -> Vec<String> {
    if win32(platform) {
        vec![format!("{name}.exe"), format!("{name}.cmd")]
    } else {
        vec![name.to_owned()]
    }
}

/// node's `accessSync`: `X_OK` for a POSIX lookup, `F_OK` for a Windows one (a plan for Windows built on any host).
#[cfg(unix)]
fn may_execute(path: &Path, windows: bool) -> bool {
    if windows {
        path.symlink_metadata().is_ok()
    } else {
        crate::sys::may_execute(path)
    }
}

/// node's `accessSync(F_OK)` on Windows.
#[cfg(not(unix))]
fn may_execute(path: &Path, _windows: bool) -> bool {
    path.symlink_metadata().is_ok()
}

/// A file the lookup's platform can start: any existing file for Windows, one with an execute bit for POSIX; never a
/// directory. An app execution alias (`WindowsApps\winget.exe`) is a reparse point that may refuse a stat: only a
/// directory that stats as one is ruled out.
pub fn is_executable_file(file: &Path, windows: bool) -> bool {
    may_execute(file, windows) && std::fs::metadata(file).map_or(true, |meta| !meta.is_dir())
}

pub fn joined(dir: &str, name: &str) -> String {
    Path::new(dir).join(name).to_string_lossy().into_owned()
}

/// The working directory and, on Windows, the per-drive ones (`=X:` of an environment) a relative PATH entry is
/// resolved against: main's, which `findOnPath` and `execFile` resolved against there. The core's own working
/// directory is the shell's, so a relative entry is resolved here, never by the OS against the core's.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Base {
    pub cwd: String,
    /// `=D:` → `D:\work`, as main's environment holds them.
    #[serde(default)]
    pub drives: BTreeMap<String, String>,
}

/// The drive letter of a Windows path (`d:` → `D:`), if it starts with one.
fn drive_of(path: &str) -> Option<String> {
    let bytes = path.as_bytes();
    (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
        .then(|| path[..2].to_ascii_uppercase())
}

/// Where `path.resolve("D:")` lands in main: its working directory when that is on D:, else its `=D:`, else `D:\`.
pub fn drive_base(drive: &str, base: &Base) -> String {
    let drive = drive.to_ascii_uppercase();
    if drive_of(&base.cwd).as_deref() == Some(drive.as_str()) {
        return base.cwd.clone();
    }
    base.drives
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(&format!("={drive}")))
        .map_or_else(|| format!("{drive}\\"), |(_, dir)| dir.clone())
}

/// `path.resolve(dir)` in main: `dir` as it is when it names its whole place, else against main's directories.
pub fn resolve_against(dir: &str, base: &Base, windows: bool) -> String {
    if !windows {
        return if dir.starts_with('/') {
            dir.to_owned()
        } else {
            joined(&base.cwd, dir)
        };
    }
    let bytes = dir.as_bytes();
    let separator = |at: usize| matches!(bytes.get(at), Some(b'\\' | b'/'));
    match drive_of(dir) {
        Some(_) if separator(2) => dir.to_owned(),
        Some(drive) => joined(&drive_base(&drive, base), &dir[2..]),
        // `\\server\share` and `\x`: the first is whole, the second is on the working directory's drive.
        None if separator(0) && separator(1) => dir.to_owned(),
        None if separator(0) => format!("{}{dir}", drive_of(&base.cwd).unwrap_or_default()),
        None => joined(&base.cwd, dir),
    }
}

/// The first `names` entry found along `path_env` (each directory tries every name in order), then the first `extra`
/// candidate that exists; never a file listed in `exclude`. A relative directory is `base`'s, so what is found is the
/// file main would find.
pub fn find_on_path(
    names: &[String],
    path_env: &str,
    platform: &str,
    extra: &[String],
    exclude: &[String],
    base: &Base,
) -> Option<String> {
    let windows = win32(platform) || cfg!(windows);
    let separator = if windows { ';' } else { ':' };
    path_env
        .split(separator)
        .filter(|dir| !dir.is_empty())
        .map(|dir| resolve_against(dir, base, windows))
        .flat_map(|dir| names.iter().map(move |name| joined(&dir, name)))
        .chain(extra.iter().cloned())
        .find(|file| !exclude.contains(file) && is_executable_file(Path::new(file), windows))
}

// ---- the hub kind -------------------------------------------------------------------------------------------------

pub const KIND: Kind = Kind {
    name: "launch",
    open: |_, _, _| Ok(()),
    call,
    close: |_| {},
};

#[derive(Deserialize)]
struct Spec {
    bin: String,
    #[serde(default)]
    args: Vec<String>,
    platform: String,
}

/// `{file, args, shell}`: what node's `spawn` (or the core's runner) is handed for `bin`.
#[derive(Serialize, Debug, PartialEq)]
pub struct Launch {
    pub file: String,
    pub args: Vec<String>,
    pub shell: bool,
}

/// [`spawn_command`], [`spawn_args`] and [`needs_shell`] of one launch.
pub fn launch(bin: &str, args: &[String], platform: &str) -> Launch {
    Launch {
        file: spawn_command(bin, platform),
        args: spawn_args(bin, args, platform),
        shell: needs_shell(bin, platform),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Find {
    names: Vec<String>,
    path_env: String,
    platform: String,
    #[serde(default)]
    extra: Vec<String>,
    #[serde(default)]
    exclude: Vec<String>,
    #[serde(flatten)]
    base: Base,
}

#[derive(Deserialize)]
struct Names {
    name: String,
    platform: String,
    /// A tool that may be an npm shim ([`launcher_names`]), else a native binary ([`executable_name`]).
    #[serde(default)]
    launcher: bool,
}

#[derive(Deserialize)]
struct Executable {
    files: Vec<String>,
    platform: String,
}

fn call(_: u64, method: &str, raw: &RawValue) -> Outcome {
    match method {
        "spec" => match params::<Spec>(raw) {
            Ok(asked) => Outcome::ok(&launch(&asked.bin, &asked.args, &asked.platform)),
            Err(fault) => Outcome::Now(Err(fault)),
        },
        "find" => match params::<Find>(raw) {
            Ok(asked) => Outcome::ok(&find_on_path(
                &asked.names,
                &asked.path_env,
                &asked.platform,
                &asked.extra,
                &asked.exclude,
                &asked.base,
            )),
            Err(fault) => Outcome::Now(Err(fault)),
        },
        "names" => match params::<Names>(raw) {
            Ok(asked) if asked.launcher => {
                Outcome::ok(&launcher_names(&asked.name, &asked.platform))
            }
            Ok(asked) => Outcome::ok(&[executable_name(&asked.name, &asked.platform)]),
            Err(fault) => Outcome::Now(Err(fault)),
        },
        "executable" => match params::<Executable>(raw) {
            Ok(asked) => {
                let windows = win32(&asked.platform) || cfg!(windows);
                let files: Vec<&String> = asked
                    .files
                    .iter()
                    .filter(|file| is_executable_file(Path::new(file), windows))
                    .collect();
                Outcome::ok(&files)
            }
            Err(fault) => Outcome::Now(Err(fault)),
        },
        _ => Outcome::fault("no_method", format!("launch has no {method}")),
    }
}

#[cfg(test)]
mod tests;
