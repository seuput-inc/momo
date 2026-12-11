//! `fs:format` and `fs.workspaceFormat` (#77 unit 11, F05): the Files editor formats its text with
//! the formatter the workspace's `.momo/formatters.json` names for the file's extension.
//!
//! A repository's command is the repository's code, so it never runs before the person allowed it: the allowance is
//! the config file's SHA-256 recorded for the workspace's real path in `<userData>/formatter-trust.json` (main hands
//! its path), and any change of the file (another command, another argument) needs a new one. Every check is here,
//! where the command runs; the core pool supplies the calling tab's folder.
//!
//! A run formats text, never a file: the editor's buffer goes in on stdin and the formatted text comes back for the
//! editor to show (and undo). It runs without a shell, in the workspace, for at most `TIMEOUT_MS`, its stdout capped
//! at the editor's write cap and its stderr at 64 KiB (`crate::run`); a timeout, a non-zero exit, a failed spawn,
//! output past the cap, output that is not UTF-8 and empty output for a non-empty buffer each fail with their own
//! code and nothing changes. A path that is a link, or whose real path is outside the workspace, is refused.

use crate::relock::Relock;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::disk;
use crate::run::{Exec, Opts, Runner};
use crate::server::{Fault, Scope};

/// The repository's declaration, relative to the workspace.
pub const CONFIG: &str = ".momo/formatters.json";
const CONFIG_MAX_BYTES: u64 = 64 * 1024;
/// How long one formatter may run.
pub const TIMEOUT_MS: u64 = 10_000;
const MAX_FORMATTERS: usize = 32;
const MAX_EXTENSIONS: usize = 32;
const MAX_ARGS: usize = 64;
const MAX_ARG_CHARS: usize = 4096;
/// Allowed workspaces kept, the newest first out.
const MAX_TRUSTED: usize = 500;
/// The last characters of a failed formatter's stderr shown to the person.
const STDERR_SHOWN: usize = 2000;
/// The argument a formatter gets the file's workspace-relative path in.
const FILE_PLACEHOLDER: &str = "{file}";

fn fault(code: &'static str, message: impl Into<String>) -> Fault {
    Fault::new(code, message)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfigFile {
    formatters: Vec<Entry>,
}

#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Entry {
    extensions: Vec<String>,
    command: Vec<String>,
    #[serde(default)]
    on_save: bool,
}

/// The workspace's config as read now.
struct Config {
    digest: String,
    entries: Vec<Entry>,
}

fn bad_config(message: impl Into<String>) -> Fault {
    fault("format_bad_config", format!("{CONFIG}: {}", message.into()))
}

fn is_link(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    meta.file_type().is_symlink()
}

/// `.momo/formatters.json` in the real workspace `root`: `None` when there is none. A link (the folder or the file),
/// anything but a regular file, a file past 64 KiB and a declaration that is not exactly the schema are refused.
fn load(root: &Path) -> Result<Option<Config>, Fault> {
    let folder = root.join(".momo");
    match std::fs::symlink_metadata(&folder) {
        Err(_) => return Ok(None),
        Ok(meta) if is_link(&meta) || !meta.is_dir() => {
            return Err(bad_config(".momo is not a plain folder"));
        }
        Ok(_) => {}
    }
    let file = folder.join("formatters.json");
    let meta = match std::fs::symlink_metadata(&file) {
        Err(_) => return Ok(None),
        Ok(meta) => meta,
    };
    if is_link(&meta) || !meta.is_file() {
        return Err(bad_config("not a plain file"));
    }
    if meta.len() > CONFIG_MAX_BYTES {
        return Err(bad_config("larger than 64 KiB"));
    }
    let bytes = std::fs::read(&file).map_err(|error| bad_config(error.to_string()))?;
    parse(&bytes).map(Some)
}

fn parse(bytes: &[u8]) -> Result<Config, Fault> {
    let parsed: ConfigFile =
        serde_json::from_slice(bytes).map_err(|error| bad_config(error.to_string()))?;
    if parsed.formatters.len() > MAX_FORMATTERS {
        return Err(bad_config("too many formatters"));
    }
    for entry in &parsed.formatters {
        if entry.extensions.is_empty()
            || entry.extensions.len() > MAX_EXTENSIONS
            || entry
                .extensions
                .iter()
                .any(|ext| normalize_extension(ext).is_none())
        {
            return Err(bad_config(
                "every formatter needs extensions such as \".md\"",
            ));
        }
        if entry.command.is_empty()
            || entry.command.len() > MAX_ARGS
            || entry.command[0].trim().is_empty()
            || entry
                .command
                .iter()
                .any(|arg| arg.chars().count() > MAX_ARG_CHARS || arg.contains('\0'))
        {
            return Err(bad_config(
                "every formatter needs a command: a program and its arguments",
            ));
        }
    }
    Ok(Config {
        digest: crate::sha256_hex(bytes),
        entries: parsed.formatters,
    })
}

/// `.md`, `md` or `.MD` as `.md`; `None` for anything that is no extension.
fn normalize_extension(ext: &str) -> Option<String> {
    let bare = ext.strip_prefix('.').unwrap_or(ext);
    if bare.is_empty()
        || bare.len() > 32
        || bare
            .chars()
            .any(|c| c == '/' || c == '\\' || c == '.' || c.is_whitespace() || c.is_control())
    {
        return None;
    }
    Some(format!(".{}", bare.to_lowercase()))
}

impl Config {
    /// The first formatter that names the file's extension.
    fn entry_for(&self, file: &Path) -> Option<&Entry> {
        let ext = normalize_extension(file.extension()?.to_str()?)?;
        self.entries.iter().find(|entry| {
            entry
                .extensions
                .iter()
                .any(|each| normalize_extension(each).as_deref() == Some(ext.as_str()))
        })
    }
}

/// The trusted workspaces: real path to the config digest the person allowed.
#[derive(Serialize, Deserialize, Default)]
struct TrustFile {
    #[serde(default)]
    roots: BTreeMap<String, Trusted>,
}

#[derive(Serialize, Deserialize, Clone)]
struct Trusted {
    digest: String,
    at: u64,
}

/// One writer of the trust file at a time.
static TRUST: Mutex<()> = Mutex::new(());

fn read_trust(store: &Path) -> TrustFile {
    std::fs::read(store)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn trusted(store: &Path, root: &str, digest: &str) -> bool {
    let _guard = TRUST.relock();
    read_trust(store)
        .roots
        .get(root)
        .is_some_and(|entry| entry.digest == digest)
}

use crate::clock::wall_ms as now_ms;

fn record_trust(store: &Path, root: &str, digest: &str) -> Result<(), Fault> {
    let _guard = TRUST.relock();
    let mut file = read_trust(store);
    // Strictly newer than every other, so the oldest goes first even within one millisecond.
    let latest = file.roots.values().map(|entry| entry.at).max().unwrap_or(0);
    file.roots.insert(
        root.to_owned(),
        Trusted {
            digest: digest.to_owned(),
            at: now_ms().max(latest + 1),
        },
    );
    while file.roots.len() > MAX_TRUSTED {
        let Some(oldest) = file
            .roots
            .iter()
            .min_by_key(|(_, entry)| entry.at)
            .map(|(key, _)| key.clone())
        else {
            break;
        };
        file.roots.remove(&oldest);
    }
    let bytes = serde_json::to_vec_pretty(&file).map_err(|error| fault("io", error.to_string()))?;
    crate::disk::tree::write_atomic_if(store, &bytes, Some(0o600), 0o700, &|| true)?;
    Ok(())
}

/// The workspace's real path, as the trust file keys it.
fn real_root(root: &str) -> Result<(PathBuf, String), Fault> {
    let real = disk::realpath(root).map_err(|error| fault("no_workspace", error.message))?;
    let key = disk::spelled(&real);
    Ok((real, key))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InspectParams {
    store: PathBuf,
    root: String,
    /// The file, resolved and confined by main; `null` when it escapes the workspace.
    resolved: Option<String>,
}

#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Inspected {
    configured: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    command: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    digest: Option<String>,
    trusted: bool,
    on_save: bool,
}

/// Which formatter the workspace names for the file, and whether the person allowed it.
fn inspected(params: InspectParams) -> Result<Inspected, Fault> {
    let (real, key) = real_root(&params.root)?;
    let file = params.resolved.ok_or_else(escapes)?;
    let config = load(&real)?;
    let found = config.as_ref().and_then(|config| {
        config
            .entry_for(Path::new(&file))
            .map(|entry| (config, entry))
    });
    let Some((config, entry)) = found else {
        return Ok(Inspected {
            configured: false,
            command: None,
            digest: None,
            trusted: false,
            on_save: false,
        });
    };
    Ok(Inspected {
        configured: true,
        command: Some(entry.command.clone()),
        digest: Some(config.digest.clone()),
        trusted: trusted(&params.store, &key, &config.digest),
        on_save: entry.on_save,
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TrustParams {
    store: PathBuf,
    root: String,
    /// The config the person saw when they allowed it.
    digest: String,
}

/// The person allowed the workspace's formatters as `digest` says they read; a config changed since is refused.
fn allow(params: TrustParams) -> Result<(), Fault> {
    let (real, key) = real_root(&params.root)?;
    let config = load(&real)?.ok_or_else(not_configured)?;
    if config.digest != params.digest {
        return Err(changed());
    }
    record_trust(&params.store, &key, &config.digest)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RunParams {
    store: PathBuf,
    root: String,
    resolved: Option<String>,
    /// The config the editor showed (and the person allowed).
    digest: String,
    /// Main's own variables (`GIT_OPTIONAL_LOCKS`, what it set since the core started): [`run`] lays them over the
    /// core's spawn environment (the login shell's exports and `PATH`), selectors and test switches dropped.
    #[serde(default)]
    env: BTreeMap<String, String>,
    /// The editor's write cap: the most text that goes in or comes back.
    max_bytes: usize,
}

fn escapes() -> Fault {
    fault("format_path_refused", "Path escapes the workspace")
}

fn not_configured() -> Fault {
    fault(
        "format_not_configured",
        format!("No formatter in {CONFIG} for this file"),
    )
}

fn changed() -> Fault {
    fault(
        "format_changed",
        format!("{CONFIG} changed since it was shown"),
    )
}

/// The file as the formatter may see it: a plain file (no link) whose real path is inside the real workspace. Its
/// workspace-relative path, `/`-separated.
fn confined(real_root: &Path, resolved: &str) -> Result<String, Fault> {
    let meta = std::fs::symlink_metadata(resolved)
        .map_err(|_| fault("format_path_refused", "File not found"))?;
    if is_link(&meta) {
        return Err(fault(
            "format_path_refused",
            "The file is a link; it is not formatted",
        ));
    }
    if !meta.is_file() {
        return Err(fault("format_path_refused", "Not a file"));
    }
    let real = std::fs::canonicalize(resolved).map_err(|_| escapes())?;
    let relative = real.strip_prefix(real_root).map_err(|_| escapes())?;
    let parts: Vec<String> = relative
        .components()
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .collect();
    if parts.is_empty() {
        return Err(escapes());
    }
    Ok(parts.join("/"))
}

/// The program `name` names: a path with a separator is the workspace's (or absolute); a bare name is looked up on the
/// `PATH` main handed over, never in the workspace itself.
fn program(real_root: &Path, name: &str, env: &BTreeMap<String, String>) -> Result<PathBuf, Fault> {
    let missing = || {
        fault(
            "format_spawn_failed",
            format!("The formatter {name} was not found"),
        )
    };
    if name.contains('/') || name.contains('\\') {
        let given = Path::new(name);
        let path = if given.is_absolute() {
            given.to_path_buf()
        } else {
            // The workspace's own program (`./node_modules/.bin/prettier`), never one above it.
            let mut path = real_root.to_path_buf();
            for part in given.components() {
                match part {
                    std::path::Component::Normal(part) => path.push(part),
                    std::path::Component::CurDir => {}
                    _ => return Err(missing()),
                }
            }
            path
        };
        return if path.is_file() {
            Ok(path)
        } else {
            Err(missing())
        };
    }
    let path_var = env
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("PATH"))
        .map_or("", |(_, value)| value.as_str());
    find_on_path(path_var, name).ok_or_else(missing)
}

#[cfg(windows)]
fn find_on_path(path_var: &str, name: &str) -> Option<PathBuf> {
    let has_extension = Path::new(name).extension().is_some();
    let names: Vec<String> = if has_extension {
        vec![name.to_owned()]
    } else {
        ["com", "exe", "bat", "cmd"]
            .iter()
            .map(|ext| format!("{name}.{ext}"))
            .collect()
    };
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    crate::windows_executable::find(Path::new("."), path_var, false, &refs)
}

#[cfg(not(windows))]
fn find_on_path(path_var: &str, name: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    std::env::split_paths(path_var)
        .filter(|dir| !dir.as_os_str().is_empty())
        .map(|dir| dir.join(name))
        .find(|candidate| {
            std::fs::metadata(candidate)
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        })
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
struct Formatted {
    /// The program, as the config names it.
    formatter: String,
    changed: bool,
}

fn tail(text: &str) -> String {
    let text = text.trim();
    let count = text.chars().count();
    if count <= STDERR_SHOWN {
        return text.to_owned();
    }
    let skip = count - STDERR_SHOWN;
    format!("…{}", text.chars().skip(skip).collect::<String>())
}

async fn format_text(
    params: RunParams,
    input: Vec<u8>,
    scope: Scope,
    timeout_ms: u64,
) -> Result<(Formatted, Vec<u8>), Fault> {
    if input.len() > params.max_bytes {
        return Err(fault(
            "format_output_too_large",
            "The text is too large to format here",
        ));
    }
    let (real, entry, relative) = {
        let root = params.root.clone();
        let resolved = params.resolved.clone();
        let digest = params.digest.clone();
        let store = params.store.clone();
        tokio::task::spawn_blocking(move || prepare(&store, &root, resolved, &digest))
            .await
            .map_err(|_| fault("internal", "The formatter check panicked"))??
    };
    let bin = program(&real, &entry.command[0], &params.env)?;
    let args: Vec<String> = entry.command[1..]
        .iter()
        .map(|arg| arg.replace(FILE_PLACEHOLDER, &relative))
        .collect();
    let runner = Runner {
        bin: disk::spelled(&bin),
        args,
        env: params.env.clone(),
        timeout_ms,
        max_bytes: params.max_bytes,
        ..Default::default()
    };
    let cwd = disk::spelled(&real);
    let ended = Exec::new(runner, scope, "format")
        .run_kept(
            &cwd,
            &[],
            Opts {
                input: Some(&input),
                ..Opts::default()
            },
        )
        .await
        .map_err(|error| {
            if error.code == "spawn_failed" {
                fault("format_spawn_failed", error.message)
            } else {
                error
            }
        })?;
    let name = entry.command[0].clone();
    if ended.timed_out {
        return Err(fault(
            "format_timeout",
            format!("{name} did not finish in {} s", timeout_ms.div_ceil(1000)),
        ));
    }
    let output = ended.output;
    if output.truncated {
        return Err(fault(
            "format_output_too_large",
            format!("{name} printed more than the editor can hold"),
        ));
    }
    if output.code != 0 {
        let detail = tail(&output.stderr);
        return Err(fault(
            "format_failed",
            if detail.is_empty() {
                format!("{name} exited with code {}", output.code)
            } else {
                format!("{name} exited with code {}: {detail}", output.code)
            },
        ));
    }
    if std::str::from_utf8(&output.stdout).is_err() {
        return Err(fault(
            "format_bad_output",
            format!("{name} printed text that is not UTF-8"),
        ));
    }
    if output.stdout.is_empty() && !input.is_empty() {
        return Err(fault(
            "format_bad_output",
            format!("{name} printed nothing"),
        ));
    }
    let changed = output.stdout != input;
    Ok((
        Formatted {
            formatter: name,
            changed,
        },
        output.stdout,
    ))
}

/// The disk side of a run: the config as allowed, the formatter for the file, the file confined.
fn prepare(
    store: &Path,
    root: &str,
    resolved: Option<String>,
    digest: &str,
) -> Result<(PathBuf, Entry, String), Fault> {
    let (real, key) = real_root(root)?;
    let resolved = resolved.ok_or_else(escapes)?;
    let config = load(&real)?.ok_or_else(not_configured)?;
    let entry = config
        .entry_for(Path::new(&resolved))
        .cloned()
        .ok_or_else(not_configured)?;
    if config.digest != digest {
        return Err(changed());
    }
    if !trusted(store, &key, &config.digest) {
        return Err(fault(
            "format_untrusted",
            format!("The formatters in {CONFIG} are not allowed in this folder"),
        ));
    }
    let relative = confined(&real, &resolved)?;
    Ok((real, entry, relative))
}

/// One Files editor request after the caller's machine and workspace have been selected.
pub async fn workspace_format(
    root: Option<String>,
    request: Value,
    store: PathBuf,
    env: impl Future<Output = Result<BTreeMap<String, String>, Fault>>,
) -> Value {
    let answer = workspace_format_result(root, request, store, env).await;
    answer.unwrap_or_else(|fault| {
        let code = match fault.code.as_ref() {
            "invalid_params" => "invalid",
            "no_workspace" => "no_workspace",
            "format_output_too_large" => "too_large",
            name => name.strip_prefix("format_").unwrap_or("failed"),
        };
        serde_json::json!({"ok":false, "code":code, "error":fault.message})
    })
}

async fn workspace_format_result(
    root: Option<String>,
    mut request: Value,
    store: PathBuf,
    env: impl Future<Output = Result<BTreeMap<String, String>, Fault>>,
) -> Result<Value, Fault> {
    use serde_json::json;
    let invalid = || Fault::invalid_params("Invalid format request");
    let action = request["action"].as_str().ok_or_else(invalid)?;
    let file = request["path"]
        .as_str()
        .filter(|s| !s.is_empty() && s.encode_utf16().count() <= 4096)
        .ok_or_else(invalid)?;
    let digest = request["digest"].as_str().unwrap_or("");
    if !matches!(action, "inspect" | "trust" | "format")
        || (action != "inspect"
            && (digest.len() != 64
                || !digest
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))))
        || (action == "format"
            && !request["content"]
                .as_str()
                .is_some_and(|s| s.len() <= super::workspace::WRITE_MAX))
    {
        return Err(invalid());
    }
    let root = root
        .filter(|s| !s.is_empty())
        .ok_or_else(super::workspace::no_workspace)?;
    let file = if super::path::is_absolute(cfg!(windows), file) {
        file.to_owned()
    } else {
        file.replace('\\', "/")
    };
    let resolved = super::workspace::within(&root, &file).ok();
    match action {
        "inspect" => {
            let result = crate::server::on_pool(
                move || {
                    inspected(InspectParams {
                        root,
                        resolved,
                        store,
                    })
                },
                "Formatter inspection panicked",
            )
            .await??;
            let mut value = json!(result);
            value["action"] = "inspect".into();
            value["ok"] = true.into();
            Ok(value)
        }
        "trust" => {
            let params = TrustParams {
                root,
                store,
                digest: digest.into(),
            };
            crate::server::on_pool(move || allow(params), "Recording formatter trust panicked")
                .await??;
            Ok(json!({"ok":true,"action":"trust"}))
        }
        _ => {
            let params = RunParams {
                root,
                store,
                resolved,
                digest: digest.into(),
                env: crate::run::over_spawn_env(&env.await?).await,
                max_bytes: super::workspace::WRITE_MAX,
            };
            let Value::String(content) = request["content"].take() else {
                return Err(invalid());
            };
            let (formatted, bytes) =
                format_text(params, content.into_bytes(), Scope::detached(), TIMEOUT_MS).await?;
            Ok(
                json!({"ok":true,"action":"format","changed":formatted.changed,"formatter":formatted.formatter,"content":String::from_utf8(bytes).map_err(Fault::internal)?}),
            )
        }
    }
}

#[cfg(test)]
mod tests;
