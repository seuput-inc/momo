//! Momo's own ssh for Settings › SSH tools (were `src/main/ssh/options.ts`, `askpass.ts`, `client.ts`, `service.ts`
//! and every process they started): the rules of a saved host and its arguments (`rules`), the config every run reads,
//! the questions an ssh asks (`askpass`), the port forwards and port watches that stay (`live`), the short runs of
//! `ssh -G`, `ssh-keygen` and `ssh-add` through the shared runner (`crate::run`), and what the person wants running
//! (`tools`: the forwards and their retry and grace clocks, the watches, the launch restore and `ssh-forwards.json`
//! through `store`).
//!
//! The page's channels are the core's: `ssh-tools:command`, `ssh-tools:agent` and `ssh-tools:prompts` (`ipc_*`), and
//! the core tells every desktop window `ssh-tools:state` and `ssh-tools:prompt` itself (`pages.broadcast`). Main only
//! starts the tools (`ssh.tools {userData, env}`, at its start and on every core's `ready`), wakes them
//! (`ssh.toolsWake`), asks a Terminal panel's command (`ssh.terminal {target}`) and closes them on quit
//! (`ssh.toolsClose`). Each run carries `How`: the three programs, the whole environment, the home folder, Momo's own
//! ssh folder, and how long a short run may take.
//!
//! Every forward and watch is one of the tools' (`launch`): it ends by the tools' stop, close or dispose, or when the
//! core's input ends (`close_all`).
//!
//! A secret never leaves through a message. An answer arrives in an `answer` command and goes to the helper that
//! asked; the core logs no request, this module's refusals of a request are fixed texts that repeat nothing of it, and
//! what an ssh was answered is cut out of its stderr before that is read (`rules::scrub`).

mod askpass;
mod live;
mod rules;
mod store;
mod tools;

use momo_base::handle;
use momo_base::relock::Relock;
use std::collections::BTreeMap;
use std::io::{self, Write as _};
use std::net::{Ipv4Addr, TcpListener};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::sync::Notify;

use askpass::Askpass;
pub use askpass::helper as askpass_helper;
use rules::{Destination, Failure, Target, refused};

use crate::fs::error::{Codes, NodeError, uv_code};
use crate::fs::order::js_trim;
use crate::ipc::{Handled, IpcContext};
use crate::run::{Exec, Opts, Output, Runner, env_any_case};
use crate::server::{Call, Events, Fault, Registry, Reply, Scope};

/// What a short run may print.
const MAX_OUTPUT: usize = 1024 * 1024;
/// The longest answer to a question, in UTF-16 units.
const ANSWER_UNITS: usize = 4000;
/// How long one short run (`ssh -G`, `ssh-keygen`, `ssh-add`) may take (main's `TOOL_TIMEOUT_MS`).
const TOOL_TIMEOUT_MS: u64 = 30_000;

/// `bytes` bytes from the system's random generator in hex, as node's `randomBytes(n).toString("hex")`: a token, a
/// question's id, a socket's name.
fn random_hex(bytes: usize) -> io::Result<String> {
    let mut raw = vec![0; bytes];
    crate::sys::random(&mut raw)?;
    Ok(crate::hex(&raw))
}

pub fn register(registry: &mut Registry) {
    registry.add("ssh.terminal", |call| Box::pin(terminal(call)));
    // Opened in the read loop: a page's command whose line follows finds the tools; the saved forwards load after.
    registry.add("ssh.tools", |call| {
        let opened = params(&call)
            .map(|ToolsParams { user_data, env }| tools::open(user_data, env, &call.events));
        Box::pin(async move {
            opened?.ensure_loaded().await?;
            Reply::json(&Done {})
        })
    });
    registry.add("ssh.toolsWake", |_call| {
        if let Some(tools) = tools::current() {
            tools.wake();
        }
        Box::pin(async { Reply::json(&Done {}) })
    });
    registry.add("ssh.toolsClose", |_call| {
        tools::close();
        Box::pin(async { Reply::json(&Done {}) })
    });
    handle!(registry, "ssh.toolsSettled", |_call| async move {
        tools::settled().await;
        Reply::json(&Done {})
    });
}

/// `ssh.tools`' params: main's userData folder, and what main's environment holds that the core was not started with
/// (`envSinceStart`), laid over the core's spawn environment for every run.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ToolsParams {
    user_data: PathBuf,
    #[serde(default)]
    env: BTreeMap<String, String>,
}

fn not_running() -> Fault {
    Fault::new("ssh_tools_unavailable", "SSH tools are not running")
}

fn running() -> Result<Arc<tools::SshTools>, Fault> {
    tools::current().ok_or_else(not_running)
}

/// Direct core IPC `ssh-tools:command`: one request of Settings › SSH tools (`SshToolsRequest`), answered with the
/// whole state. Taken as the lane makes the call, before anything awaits: requests change the state in their order.
pub fn ipc_command(_ctx: IpcContext, args: Vec<serde_json::Value>) -> Handled {
    let request = args.into_iter().next().unwrap_or(serde_json::Value::Null);
    let command = running().map(|tools| tools.command(request));
    Box::pin(async move { Ok(Some(command?.await?)) })
}

/// Direct core IPC `ssh-tools:agent`: the ssh-agent and key state (`SshAgentStatus`).
pub fn ipc_agent(_ctx: IpcContext, _args: Vec<serde_json::Value>) -> Handled {
    Box::pin(async move {
        let how = running()?.how().await;
        let status = agent_status(&how, Scope::detached()).await?;
        Ok(Some(serde_json::to_value(status).map_err(Fault::internal)?))
    })
}

/// Direct core IPC `ssh-tools:prompts`: the questions waiting now, or `[]` when none wait.
pub fn ipc_prompts(_ctx: IpcContext, _args: Vec<serde_json::Value>) -> Handled {
    Box::pin(async move {
        let prompts = tools::current()
            .map(|tools| tools.prompts())
            .unwrap_or_default();
        let value = serde_json::to_value(prompts).map_err(Fault::internal)?;
        Ok(Some(value))
    })
}

/// A request's params; what does not read as them is refused in fixed words, which repeat nothing of the request (a
/// request can carry an answer and always carries the environment).
fn params<T: DeserializeOwned>(call: &Call) -> Result<T, Fault> {
    serde_json::from_str(call.params.get()).map_err(|_| refused("Invalid SSH tools request"))
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, Fault> + Send + 'static,
) -> Result<T, Fault> {
    crate::server::on_pool(work, "The ssh tools' disk work panicked").await?
}

#[derive(Serialize)]
struct Done {}

/// How ssh is run (`How::of`), read when a run starts.
#[derive(Clone)]
struct How {
    /// The three programs: names for the `PATH` of `env`, or the paths a test's stand-ins are at.
    ssh: String,
    ssh_add: String,
    ssh_keygen: String,
    /// The whole environment of each process.
    env: BTreeMap<String, String>,
    /// The person's home folder: `~/.ssh` is under it.
    home: String,
    /// Momo's own ssh folder (`<userData>/ssh`): the config and the known_hosts it pins.
    dir: String,
    /// How long one short run may take.
    timeout_ms: u64,
}

impl How {
    /// How the core's own tools run ssh (was main's `SshCore.#how`): over `env`, the three programs from its `PATH`, or
    /// beside its `MOMO_SSH` (the tests' stand-ins, whose siblings keep its extension: `ssh.cmd` → `ssh-add.cmd`); the
    /// home folder from its `HOME` (Windows: `USERPROFILE`), else the system's; `<userData>/ssh`; 30 s a short run.
    fn of(env: BTreeMap<String, String>, user_data: &Path) -> How {
        let over = env
            .get("MOMO_SSH")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from);
        let tool = |name: &str| match &over {
            None => name.to_owned(),
            Some(over) if name == "ssh" => over.to_string_lossy().into_owned(),
            Some(over) => {
                let extension = over
                    .extension()
                    .map(|extension| format!(".{}", extension.to_string_lossy()))
                    .unwrap_or_default();
                over.with_file_name(format!("{name}{extension}"))
                    .to_string_lossy()
                    .into_owned()
            }
        };
        let named = if cfg!(windows) {
            env_any_case(&env, "USERPROFILE")
        } else {
            env.get("HOME").map(String::as_str)
        };
        let home = named
            .filter(|home| !home.is_empty())
            .map(str::to_owned)
            .or_else(|| std::env::home_dir().map(|home| home.to_string_lossy().into_owned()))
            .unwrap_or_default();
        How {
            ssh: tool("ssh"),
            ssh_add: tool("ssh-add"),
            ssh_keygen: tool("ssh-keygen"),
            home,
            dir: user_data.join("ssh").to_string_lossy().into_owned(),
            timeout_ms: TOOL_TIMEOUT_MS,
            env,
        }
    }

    fn runner(&self, program: &str) -> Runner {
        Runner {
            bin: program.to_owned(),
            args: Vec::new(),
            env: self.env.clone(),
            timeout_ms: self.timeout_ms,
            max_bytes: MAX_OUTPUT,
            ..Default::default()
        }
    }
}

fn joined(base: &str, parts: &[&str]) -> String {
    let mut path = Path::new(base).to_path_buf();
    path.extend(parts);
    path.to_string_lossy().into_owned()
}

/// `fsp.mkdir(dir, { recursive: true, mode: 0o700 })`, failing in node's words.
fn make_dir(dir: &str) -> Result<(), Fault> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder
        .create(dir)
        .map_err(|error| NodeError::new(&error, "mkdir", Some(dir)).fault(Codes::None))
}

/// The config of every run and the known_hosts it pins.
struct Config {
    file: String,
    known_hosts: String,
}

/// Writes `<dir>/config` (`rules::config_text`) unless it already reads so: runs that start together never see half
/// a file, and one that was removed or changed is written again.
fn write_config(dir: &str, home: &str) -> Result<Config, Fault> {
    static WRITING: Mutex<()> = Mutex::new(());
    let config = Config {
        file: joined(dir, &["config"]),
        known_hosts: joined(dir, &["known_hosts"]),
    };
    let text = rules::config_text(&config.known_hosts, &joined(home, &[".ssh", "config"]))?;
    let _one_writer = WRITING.relock();
    make_dir(dir)?;
    if std::fs::read(&config.file).is_ok_and(|written| written == text.as_bytes()) {
        return Ok(config);
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
        .open(&config.file)
        .and_then(|mut file| file.write_all(text.as_bytes()))
        .map_err(|error| NodeError::new(&error, "open", Some(&config.file)).fault(Codes::None))?;
    Ok(config)
}

async fn config_of(how: &How) -> Result<Config, Fault> {
    let (dir, home) = (how.dir.clone(), how.home.clone());
    blocking(move || write_config(&dir, &home)).await
}

fn closed_fault() -> Fault {
    Fault::new("ssh_closed", "The SSH tools were closed")
}

/// Ends the tools that report to `events`' output, or to none any more. `serve` calls it when its input ended: a main
/// that died never asks for the close, and what stays must not outlive the input (each ssh is asked to end, the
/// listeners' sockets go).
pub fn close_all(events: &Events) {
    tools::close_for(events);
}

fn listen_fault(error: io::Error) -> Fault {
    Fault::new("io", format!("listen {}", uv_code(&error)))
}

/// A free port on this computer's loopback: `wanted` when it is free, else one the system picks.
fn free_port(wanted: u16) -> Result<u16, Fault> {
    free_port_by(wanted, |port| {
        TcpListener::bind((Ipv4Addr::LOCALHOST, port))
            .and_then(|listener| listener.local_addr())
            .map(|address| address.port())
            .ok()
    })
}

/// `free_port` with the binding injected: `bound(port)` is the port got, or `None` when it is taken.
fn free_port_by(wanted: u16, bound: impl Fn(u16) -> Option<u16>) -> Result<u16, Fault> {
    bound(wanted)
        .or_else(|| bound(0))
        .ok_or_else(|| Fault::new("no_port", "No free local port"))
}

/// Before a forward connects: is it a host and two ports (`rules`), and which local port is free (`free`).
fn plan_by(
    target: &Target,
    remote_port: f64,
    local_port: f64,
    free: impl Fn(u16) -> Result<u16, Fault>,
) -> Result<u16, Fault> {
    target.clone().destination()?;
    rules::port(remote_port)?;
    free(rules::port(local_port)?)
}

enum Stays {
    Forward { local_port: u16 },
    Watch,
}

/// What a run that stays tells while it runs.
enum Heard<'a> {
    /// A forward's local port accepts connections.
    Up,
    /// A watch's listing differs from the one before; `opened` are the ports the first listing did not have.
    Ports { ports: &'a [u16], opened: &'a [u16] },
}

/// node's `spawn <program> ENOENT` for a program that is not there.
fn spawn_failure(program: &str, error: &io::Error) -> String {
    let code = if error.kind() == io::ErrorKind::NotFound {
        "ENOENT"
    } else {
        uv_code(error)
    };
    format!("spawn {program} {code}")
}

/// Starts an ssh that stays: `args` behind `-F <config>`, asking through `askpass` on behalf of `destination`. `heard`
/// hears it while it runs; `ended` hears once why it ended, also for an ssh that could not start (the supervisor
/// reported that as its stderr too). `stop` asks it to end. Nothing here waits: it can be called under a lock.
#[allow(clippy::too_many_arguments)]
fn launch(
    how: &How,
    config: Config,
    askpass: Arc<Askpass>,
    destination: &Destination,
    stays: Stays,
    args: Vec<String>,
    stop: Arc<Notify>,
    mut heard: impl FnMut(Heard<'_>) + Send + 'static,
    ended: impl FnOnce(Failure) + Send + 'static,
) -> Result<(), Fault> {
    let display = how.env.get("DISPLAY").map(String::as_str);
    let (token, env) = askpass
        .grant(&destination.name, display)
        .map_err(|error| Fault::new("io", format!("random {}", uv_code(&error))))?;
    let mut all = vec!["-F".to_owned(), config.file];
    all.extend(args);
    let runner = how.runner(&how.ssh);
    let started = live::start(&runner, &all, &env);
    tokio::spawn(async move {
        let stderr = match (started, stays) {
            (Err(error), _) => spawn_failure(&runner.bin, &error),
            (Ok(running), Stays::Forward { local_port }) => {
                running
                    .forward(&stop, local_port, || heard(Heard::Up))
                    .await
            }
            (Ok(running), Stays::Watch) => {
                running
                    .watch(&stop, |ports, opened| heard(Heard::Ports { ports, opened }))
                    .await
            }
        };
        let secrets = askpass.release(&token);
        ended(rules::classify_failure(&rules::scrub(stderr, &secrets)));
    });
    Ok(())
}

/// Whether an answer is too long to be one: refused before it reaches a helper.
fn overlong(value: Option<&String>) -> bool {
    value.is_some_and(|value| value.encode_utf16().count() > ANSWER_UNITS)
}

/// The short runs of one request (`ssh -G`, `ssh-keygen`, `ssh-add`), held to its scope.
struct Short<'a> {
    how: &'a How,
    scope: Scope,
}

impl Short<'_> {
    /// What the program did, or `None` when it could not start or ran past its time (the TypeScript's `run` never
    /// threw); a cancelled request fails.
    async fn run(&self, program: &str, args: &[&str]) -> Result<Option<Output>, Fault> {
        let exec = Exec::new(self.how.runner(program), self.scope.clone(), "ssh");
        match exec.run(".", args, Opts::default()).await {
            Ok(output) => Ok(Some(output)),
            Err(fault) if fault.code == "cancelled" => Err(fault),
            Err(_) => Ok(None),
        }
    }
}

/// The names in `~/.ssh` that end in `.pub`, in JavaScript's sort order; none when the folder cannot be read.
fn public_keys(home: &str) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(joined(home, &[".ssh"]))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".pub"))
        .collect();
    names.sort_by(|a, b| crate::aimemory::value::js_order(a, b));
    names
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Agent {
    agent: &'static str,
    agent_keys: Vec<String>,
    key_files: Vec<String>,
    keygen: bool,
}

/// Does an ssh-agent answer, which keys does it hold, which key files exist, can a key be made (`SshAgentStatus`).
async fn agent_status(how: &How, scope: Scope) -> Result<Agent, Fault> {
    let short = Short { how, scope };
    let home = how.home.clone();
    let (listed, keygen, key_files) = tokio::join!(
        short.run(&how.ssh_add, &["-l"]),
        short.run(&how.ssh_keygen, &["-?"]),
        blocking(move || Ok(public_keys(&home))),
    );
    let (listed, keygen, key_files) = (listed?, keygen?, key_files?);
    // ssh-add -l: 0 = keys listed, 1 = an agent without keys, 2 = no agent to talk to.
    let agent = match listed.as_ref().map(|output| output.code) {
        Some(0 | 1) => "available",
        Some(2) => "none",
        _ => "error",
    };
    let agent_keys = listed
        .filter(|output| output.code == 0)
        .map(|output| {
            output
                .text()
                .split('\n')
                .map(js_trim)
                .filter(|line| !line.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    Ok(Agent {
        agent,
        agent_keys,
        key_files,
        keygen: keygen.is_some(),
    })
}

/// "Create a key": `~/.ssh/id_ed25519` without a passphrase, never over a key that is there.
async fn make_key(how: &How, scope: Scope) -> Result<(), Fault> {
    let dir = joined(&how.home, &[".ssh"]);
    let key = joined(&dir, &["id_ed25519"]);
    let there = {
        let key = key.clone();
        blocking(move || {
            make_dir(&dir)?;
            Ok(std::fs::metadata(&key).is_ok())
        })
        .await?
    };
    if there {
        return Ok(());
    }
    let short = Short { how, scope };
    let args = [
        "-q",
        "-t",
        "ed25519",
        "-N",
        "",
        "-C",
        "momo",
        "-f",
        key.as_str(),
    ];
    let made = short.run(&how.ssh_keygen, &args).await?;
    if made.is_none_or(|output| output.code != 0) {
        return Err(Fault::new("ssh_failed", "ssh-keygen failed"));
    }
    Ok(())
}

/// "Add keys to the agent": `ssh-add` for every private key in `~/.ssh` that has its `.pub` beside it.
async fn add_keys(how: &How, scope: Scope) -> Result<(), Fault> {
    let home = how.home.clone();
    let keys = blocking(move || {
        Ok(public_keys(&home)
            .iter()
            .map(|name| joined(&home, &[".ssh", &name[..name.len() - ".pub".len()]]))
            .filter(|key| std::fs::metadata(key).is_ok())
            .collect::<Vec<_>>())
    })
    .await?;
    let short = Short { how, scope };
    for key in keys {
        let keychain = ["--apple-use-keychain", key.as_str()];
        let args = if cfg!(target_os = "macos") {
            &keychain[..]
        } else {
            &keychain[1..]
        };
        short.run(&how.ssh_add, args).await?;
    }
    Ok(())
}

/// A saved host: `ssh.terminal`'s params.
#[derive(Deserialize)]
struct TerminalParams {
    target: serde_json::Value,
}

/// What a terminal runs to reach a saved host (Orca's plain SSH terminal, `plain-ssh-terminal`).
#[derive(Serialize, Debug)]
pub struct TerminalCommand {
    pub bin: String,
    pub args: Vec<String>,
}

/// `ssh.terminal {target}`, with the running tools' `How`.
async fn terminal(call: Call) -> Result<Reply, Fault> {
    let TerminalParams { target } = params(&call)?;
    Reply::json(&terminal_program(&target).await?)
}

/// The program a Terminal panel terminal of the saved host `target` runs (`ssh.terminal`, `terminal/`'s create).
pub async fn terminal_program(target: &serde_json::Value) -> Result<TerminalCommand, Fault> {
    let target = tools::target(Some(target))?;
    let how = running()?.how().await;
    terminal_command(&how, target).await
}

/// `ssh -F <config>` and the host's own arguments, for a terminal of the Terminal panel to run in its PTY: the PTY asks
/// the person whatever ssh asks (password, host key), so no askpass is granted and nothing is started here.
async fn terminal_command(how: &How, target: Target) -> Result<TerminalCommand, Fault> {
    let destination = target.destination()?;
    let config = config_of(how).await?;
    let mut args = vec!["-F".to_owned(), config.file];
    args.extend(destination.args());
    Ok(TerminalCommand {
        bin: how.ssh.clone(),
        args,
    })
}

/// Drops the saved key of a host and of every ProxyJump hop on the way to it from Momo's known_hosts, so the next
/// connection asks again.
async fn forget(how: &How, scope: Scope, target: Target) -> Result<(), Fault> {
    let destination = target.destination()?;
    let config = config_of(how).await?;
    let short = Short { how, scope };
    let resolve = destination.resolve_args();
    let mut args = vec!["-F", config.file.as_str()];
    args.extend(resolve.iter().map(String::as_str));
    let resolved = short
        .run(&how.ssh, &args)
        .await?
        .map(|output| output.text())
        .unwrap_or_default();
    for name in rules::known_host_names(&resolved, destination.host()) {
        let args = ["-R", name.as_str(), "-f", config.known_hosts.as_str()];
        short.run(&how.ssh_keygen, &args).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::time::Duration;

    use serde_json::{Value, json};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf};
    use tokio::sync::mpsc::UnboundedReceiver;

    use super::*;

    fn temp(name: &str) -> String {
        let dir = std::env::temp_dir().join(format!("momo-core-ssh-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.to_string_lossy().into_owned()
    }

    #[test]
    fn makes_tokens_from_the_system_s_random_generator() {
        let tokens: HashSet<String> = (0..200).map(|_| random_hex(24).unwrap()).collect();
        assert_eq!(tokens.len(), 200);
        assert!(
            tokens.iter().all(
                |token| token.len() == 48 && token.bytes().all(|byte| byte.is_ascii_hexdigit())
            )
        );
        assert_eq!(random_hex(6).unwrap().len(), 12);
    }

    #[test]
    fn picks_the_wanted_local_port_when_it_is_free() {
        let taken = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = taken.local_addr().unwrap().port();
        let other = free_port(port).unwrap();
        assert_ne!(other, port);
        drop(taken);
        // Not `free_port(port) == port` on the real stack: tests running beside this one take the freed ephemeral
        // port between the drop and the call.
        assert_eq!(free_port_by(port, Some).unwrap(), port);
        assert_eq!(
            free_port_by(port, |asked| (asked == 0).then_some(1234)).unwrap(),
            1234
        );
    }

    #[test]
    fn writes_the_config_once_and_again_when_it_changed() {
        let root = temp("config");
        let dir = joined(&root, &["user", "ssh"]);
        let config = write_config(&dir, "/home/me").unwrap();
        assert_eq!(config.file, joined(&dir, &["config"]));
        assert_eq!(config.known_hosts, joined(&dir, &["known_hosts"]));
        let text = std::fs::read_to_string(&config.file).unwrap();
        assert!(text.contains(&format!(
            "UserKnownHostsFile \"{}\"",
            config.known_hosts.replace('\\', "/")
        )));
        assert!(text.contains("Include \"/home/me/.ssh/config\""));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |path: &str| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&config.file), 0o600);
            assert_eq!(mode(&dir), 0o700);
        }
        // What already reads so is left alone; what was changed is written again.
        let written = std::fs::metadata(&config.file).unwrap().modified().unwrap();
        write_config(&dir, "/home/me").unwrap();
        assert_eq!(
            std::fs::metadata(&config.file).unwrap().modified().unwrap(),
            written
        );
        std::fs::write(&config.file, "Host *\n  StrictHostKeyChecking no\n").unwrap();
        write_config(&dir, "/home/me").unwrap();
        assert_eq!(std::fs::read_to_string(&config.file).unwrap(), text);
        // A file where the folder belongs fails in node's words, and is not remembered.
        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::write(&dir, "in the way").unwrap();
        let fault = write_config(&dir, "/home/me").err().unwrap();
        assert_eq!(
            fault.message,
            format!("EEXIST: file already exists, mkdir '{dir}'")
        );
        std::fs::remove_file(&dir).unwrap();
        write_config(&dir, "/home/me").unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn lists_public_keys_in_javascript_s_order() {
        let home = temp("keys");
        let dir = joined(&home, &[".ssh"]);
        std::fs::create_dir_all(&dir).unwrap();
        for name in [
            "b.pub",
            "a.pub",
            "id_ed25519",
            "Z.pub",
            "config",
            "é.pub",
            "pub",
        ] {
            std::fs::write(joined(&dir, &[name]), "x").unwrap();
        }
        assert_eq!(public_keys(&home), ["Z.pub", "a.pub", "b.pub", "é.pub"]);
        assert_eq!(
            public_keys(&joined(&home, &["missing"])),
            Vec::<String>::new()
        );
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn plans_no_forward_for_a_hostile_host_or_a_port_past_the_range() {
        let target: Target =
            serde_json::from_value(json!({ "name": "box", "host": "box.example" })).unwrap();
        let hostile: Target =
            serde_json::from_value(json!({ "name": "box", "host": "-oProxyCommand=touch pwned" }))
                .unwrap();
        let refused = |target: &Target, local: f64| {
            plan_by(target, 80.0, local, |_| panic!("asked for a port")).unwrap_err()
        };
        assert_eq!(refused(&hostile, 80.0).message, "Invalid host");
        assert_eq!(refused(&target, 70_000.0).message, "Invalid port");
        assert_eq!(plan_by(&target, 80.0, 80.0, Ok).unwrap(), 80);
    }

    /// How the tests run ssh: `ssh` (a stand-in, or a path that is not there) and no ssh-add or ssh-keygen, under
    /// `root`.
    fn how(root: &str, ssh: &str) -> How {
        How {
            ssh: ssh.to_owned(),
            ssh_add: joined(root, &["no-such-ssh-add"]),
            ssh_keygen: joined(root, &["no-such-ssh-keygen"]),
            env: BTreeMap::new(),
            home: joined(root, &["home"]),
            dir: joined(root, &["user", "ssh"]),
            timeout_ms: 10_000,
        }
    }

    /// What a run that stays told.
    #[derive(Debug, PartialEq)]
    enum Told {
        Up,
        Ports(Vec<u16>, Vec<u16>),
        Exit(Failure),
    }

    /// Starts an ssh that stays for `box` at `host`, as the tools start one; hands what it tells and its stop.
    async fn stay(how: &How, host: &str, stays: Stays) -> (UnboundedReceiver<Told>, Arc<Notify>) {
        let target: Target =
            serde_json::from_value(json!({ "name": "box", "host": host })).unwrap();
        let destination = target.destination().unwrap();
        let config = config_of(how).await.unwrap();
        let askpass = Arc::new(Askpass::start(Duration::from_secs(60), |_| {}).unwrap());
        let args = match stays {
            Stays::Forward { local_port } => destination.forward_args(local_port, 80),
            Stays::Watch => destination.watch_args(5),
        };
        let (tell, told) = tokio::sync::mpsc::unbounded_channel();
        let stop = Arc::new(Notify::new());
        let heard_tell = tell.clone();
        let heard = move |heard: Heard<'_>| {
            let _ = heard_tell.send(match heard {
                Heard::Up => Told::Up,
                Heard::Ports { ports, opened } => Told::Ports(ports.to_vec(), opened.to_vec()),
            });
        };
        let ended = move |failure| {
            let _ = tell.send(Told::Exit(failure));
        };
        let stopper = Arc::clone(&stop);
        launch(
            how,
            config,
            askpass,
            &destination,
            stays,
            args,
            stopper,
            heard,
            ended,
        )
        .unwrap();
        (told, stop)
    }

    async fn next(told: &mut UnboundedReceiver<Told>) -> Told {
        tokio::time::timeout(Duration::from_secs(30), told.recv())
            .await
            .expect("the ssh told nothing for 30 s")
            .expect("the run ended without its exit")
    }

    fn failure(kind: &'static str, message: &str) -> Told {
        Told::Exit(Failure {
            kind,
            message: message.to_owned(),
        })
    }

    #[tokio::test]
    async fn reports_an_ssh_that_cannot_start_in_node_s_words() {
        let root = temp("missing");
        let missing = joined(&root, &["no-such-ssh"]);
        let stays = Stays::Forward { local_port: 18080 };
        let (mut told, _stop) = stay(&how(&root, &missing), "box.example", stays).await;
        assert_eq!(
            next(&mut told).await,
            failure("dropped", &format!("spawn {missing} ENOENT"))
        );
        let config = std::fs::read_to_string(joined(&root, &["user", "ssh", "config"])).unwrap();
        assert!(config.starts_with("# Written by Momo"));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A stand-in ssh at `<root>/ssh`: a shell script that ignores ssh's arguments. It is written by a process of its
    /// own, so that no process this test binary starts meanwhile holds it open for writing (exec would refuse it).
    #[cfg(unix)]
    fn stand_in(root: &str, script: &str) -> String {
        std::fs::create_dir_all(root).unwrap();
        let path = joined(root, &["ssh"]);
        let written = std::process::Command::new("/bin/sh")
            .args([
                "-c",
                "printf '#!/bin/sh\\n%s\\n' \"$1\" > \"$2\" && chmod 755 \"$2\"",
                "sh",
                script,
                &path,
            ])
            .status()
            .unwrap();
        assert!(written.success());
        path
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_watch_tells_its_listings_and_is_gone_when_its_stop_is_answered_by_its_exit() {
        // The stand-in writes its stderr before its listings: the test stops it once the second listing is told, and
        // an ssh stopped before it wrote its last words ends as plain "ssh exited" (ci run 43440539910).
        let root = temp("watch");
        let pid_file = joined(&root, &["pid"]);
        let ssh = stand_in(
            &root,
            &format!(
                "echo $$ > '{pid_file}'
echo 'debug1: noise' >&2
echo 'Connection to box closed by remote host.' >&2
printf 'LISTEN 0 1 127.0.0.1:22 x\\n__momo_ports__\\nLISTEN 0 1 127.0.0.1:22 x\\n__momo_ports__\\n'
printf 'LISTEN 0 1 [::]:3000 x\\nLISTEN 0 1 127.0.0.1:22 x\\n__momo_ports__\\n'
exec sleep 600"
            ),
        );
        let (mut told, stop) = stay(&how(&root, &ssh), "box.example", Stays::Watch).await;
        assert_eq!(next(&mut told).await, Told::Ports(vec![22], vec![]));
        // The listing that repeats the first is not told.
        assert_eq!(
            next(&mut told).await,
            Told::Ports(vec![22, 3000], vec![3000])
        );
        stop.notify_one();
        assert_eq!(
            next(&mut told).await,
            failure("dropped", "Connection to box closed by remote host.")
        );
        let pid = std::fs::read_to_string(&pid_file).unwrap();
        let alive = std::process::Command::new("kill")
            .args(["-0", pid.trim()])
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success();
        assert!(!alive, "the ssh outlived the report of its end");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_forward_that_ends_by_itself_says_why_and_a_stop_ends_one_that_stays() {
        let root = temp("forward");
        let ssh = stand_in(
            &root,
            "case \"$*\" in
*refused.example*) echo 'me@box: Permission denied (publickey).' >&2; exit 255;;
*) exec sleep 600;;
esac",
        );
        let how = how(&root, &ssh);
        let forward = || Stays::Forward { local_port: 18081 };
        let (mut stays, stop) = stay(&how, "box.example", forward()).await;
        let (mut refused, _) = stay(&how, "refused.example", forward()).await;
        assert_eq!(
            next(&mut refused).await,
            failure("refused", "me@box: Permission denied (publickey).")
        );
        stop.notify_one();
        assert_eq!(next(&mut stays).await, failure("dropped", "ssh exited"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn a_terminal_s_ssh_reads_the_pinned_config_and_never_takes_a_hostile_host() {
        let root = temp("terminal");
        let how = how(&root, "ssh");
        let hostile = json!({ "name": "box", "host": "-oProxyCommand=touch pwned" });
        let refused = terminal_command(&how, serde_json::from_value(hostile).unwrap())
            .await
            .unwrap_err();
        assert_eq!(refused.message, "Invalid host");
        assert!(!Path::new(&joined(&root, &["user"])).exists());
        let target = json!({
            "name": "box", "host": "box.example", "username": "me", "port": 2222,
        });
        let command = terminal_command(&how, serde_json::from_value(target).unwrap())
            .await
            .unwrap();
        let config = joined(&root, &["user", "ssh", "config"]);
        assert_eq!(command.bin, "ssh");
        assert_eq!(
            command.args,
            ["-F", &config, "-p", "2222", "-l", "me", "--", "box.example"]
        );
        assert!(Path::new(&config).exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn runs_the_programs_beside_momo_ssh_and_reads_home_from_the_environment() {
        let user_data = Path::new("/data/momo");
        let mut env = BTreeMap::from([("PATH".to_owned(), "/bin".to_owned())]);
        let home_name = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        env.insert(home_name.to_owned(), "/home/me".to_owned());
        let how = How::of(env.clone(), user_data);
        assert_eq!(
            (
                how.ssh.as_str(),
                how.ssh_add.as_str(),
                how.ssh_keygen.as_str()
            ),
            ("ssh", "ssh-add", "ssh-keygen")
        );
        assert_eq!(how.home, "/home/me");
        assert_eq!(how.dir, user_data.join("ssh").to_string_lossy());
        assert_eq!(how.timeout_ms, 30_000);
        env.insert("MOMO_SSH".to_owned(), "/fake/bin/ssh.cmd".to_owned());
        let how = How::of(env.clone(), user_data);
        assert_eq!(how.ssh, "/fake/bin/ssh.cmd");
        assert_eq!(Path::new(&how.ssh_add), Path::new("/fake/bin/ssh-add.cmd"));
        assert_eq!(
            Path::new(&how.ssh_keygen),
            Path::new("/fake/bin/ssh-keygen.cmd")
        );
        // The whole environment reaches every process, `MOMO_SSH` too, as main's `process.env` did.
        assert_eq!(how.env, env);
    }

    /// SSH's methods over an in-process pipe, as main speaks to the core.
    async fn core() -> (BufReader<ReadHalf<DuplexStream>>, WriteHalf<DuplexStream>) {
        let mut registry = crate::server::Registry::default();
        register(&mut registry);
        let (client, server) = tokio::io::duplex(1 << 16);
        let (server_read, server_write) = tokio::io::split(server);
        tokio::spawn(crate::server::serve(server_read, server_write, registry));
        let (client_read, client_write) = tokio::io::split(client);
        (BufReader::new(client_read), client_write)
    }

    #[tokio::test]
    async fn refuses_a_request_without_repeating_anything_of_it() {
        const SECRET: &str = "correct-horse-battery-staple";
        let (mut lines, mut write) = core().await;
        let requests = [
            json!({ "userData": "/data", "env": { "SSH_AUTH_TOKEN": SECRET, "BROKEN": 5 } }),
            json!({ "env": { "SSH_AUTH_TOKEN": SECRET } }),
        ]
        .map(|params| ("ssh.tools", params))
        .into_iter()
        .chain([
            (
                "ssh.terminal",
                json!({ "target": { "name": SECRET, "host": 5 } }),
            ),
            ("ssh.terminal", json!({ "target": [SECRET] })),
        ]);
        for (id, (method, params)) in (1..).zip(requests) {
            let frame = json!({ "id": id, "method": method, "params": params });
            write
                .write_all(format!("{frame}\n").as_bytes())
                .await
                .unwrap();
            let answer = loop {
                let mut line = String::new();
                tokio::time::timeout(Duration::from_secs(30), lines.read_line(&mut line))
                    .await
                    .expect("the core sent nothing for 30 s")
                    .unwrap();
                let frame: Value = serde_json::from_str(&line).unwrap();
                if frame["id"] == id {
                    break frame;
                }
                assert!(!line.contains(SECRET), "{line}");
            };
            assert_eq!(
                answer["error"],
                json!({ "code": "invalid_request", "message": "Invalid SSH tools request" }),
                "{method}"
            );
        }
    }
}
