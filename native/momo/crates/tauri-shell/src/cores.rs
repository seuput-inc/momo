//! The momo-core processes main asks for, owned by the shell and independent of Node (H final,
//! docs/rust-node-removal.md §3): the `owner.rs` link (`crates/core/src/owner.rs`, the same file `momo-core --own`
//! runs), the one owner that spawns the cores and holds their stdio, and the end of every core. A core's `core.*` events
//! are logged, its end reaches `core_ipc`, and its page pushes go into the windows' outboxes (`core_pages`). Whoever
//! asks for the cores (today main over `node_host::core_owner`) hears their events through `forward_events` and sends its
//! requests through `handle`, whose `core.start` is `start`, a Rust call that needs no Node; the rest of the shell only
//! ends them (`end_all`). Deleting `node_host` leaves this module whole. `start_own` is the Node-free start B4 (#361)
//! calls once `node_host` is gone: the shell mints the generation, the clients endpoint and the environment main mints
//! today (`CoreProcess.#start`, `src/main/core/process.ts`), and the same `start` hands the endpoint to `core_ipc`.

use crate::{core_ipc, core_pages, log};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, PoisonError};

// The owner of the momo-core processes (the same file `momo-core --own` runs; its stdio server is that binary's only).
#[allow(dead_code)]
#[path = "../../core/src/owner.rs"]
pub(crate) mod owner;

/// Where the cores' `core.ended` (and other non-start) events go after the shell has seen them: the asker's
/// connection. Set once, before the first core can start.
static FORWARD: OnceLock<fn(&str, Value)> = OnceLock::new();

/// Sends the cores' events, after the shell's own handling, to `forward` (the asker of the cores). The first call wins.
pub(crate) fn forward_events(forward: fn(&str, Value)) {
    let _ = FORWARD.set(forward);
}

/// Spawns the cores asked for, holds their stdio and reports their end (`core.*` events). Each core's page pushes go
/// into the windows' outboxes (`core_pages`), in its stdout's order.
pub(crate) fn owner() -> &'static Arc<owner::Owner> {
    static OWNER: LazyLock<Arc<owner::Owner>> = LazyLock::new(|| {
        owner::Owner::with_pages(
            Arc::new(|event: &str, data: Value| {
                if matches!(event, "core.started" | "core.startFailed" | "core.ended") {
                    log::log(event, data.clone());
                }
                if matches!(event, "core.started" | "core.startFailed") {
                    return;
                }
                if event == "core.ended"
                    && let Some(generation) = data["generation"].as_u64()
                {
                    core_ipc::ended(generation);
                    forget_place(generation);
                }
                if let Some(forward) = FORWARD.get() {
                    forward(event, data);
                }
            }),
            Some(Arc::new(|page: owner::PageEvent| match page {
                owner::PageEvent::Push(push) => {
                    core_pages::push(push.generation, push.win, &push.ch, push.pushed, &push.data)
                }
                owner::PageEvent::Ended { generation } => {
                    core_ipc::ended(generation);
                    core_pages::ended(generation);
                }
            })),
        )
    });
    &OWNER
}

/// Runs one owner request (`core.*`, PROTOCOL.md › 12a); `reply` gets its answer. `core.start` goes through `start`.
/// False when the owner does not know `method` (`reply` is then dropped unanswered).
pub(crate) fn handle(method: &str, params: &Value, reply: owner::Reply) -> bool {
    if method == "core.start" {
        return start(params, reply);
    }
    owner().handle(method, params, reply)
}

/// Starts a core (`core.start`'s `params`: its `generation`, program, args and `env`) from Rust, with or without Node.
/// `core_ipc` hears the generation as starting before the owner spawns it; once `reply` has the owner's answer, a
/// started core with a `MOMO_CLIENTS` endpoint and `MOMO_CLIENTS_TOKEN` is `core_ipc::started`, anything else
/// `core_ipc::ended`. False when the owner does not take `core.start` (`reply` is then dropped unanswered).
pub(crate) fn start(params: &Value, reply: owner::Reply) -> bool {
    let generation = params["generation"].as_u64();
    let address = params["env"]["MOMO_CLIENTS"].as_str().map(str::to_owned);
    let token = params["env"]["MOMO_CLIENTS_TOKEN"]
        .as_str()
        .map(str::to_owned);
    if let Some(generation) = generation {
        core_ipc::starting(generation);
    }
    let reply: owner::Reply = Box::new(move |result| {
        let ok = result.is_ok();
        reply(result);
        if let Some(generation) = generation {
            match (ok, address, token) {
                (true, Some(address), Some(token)) => core_ipc::started(generation, address, token),
                _ => core_ipc::ended(generation),
            }
        }
    });
    owner().handle("core.start", params, reply)
}

/// Ends every core and waits until they and what they run are gone (the quit's last step, or a forced end).
pub(crate) fn end_all() {
    owner().end_all();
}

/// The generations the shell mints itself (`start_own`) count from here: main's count from 1, one per start, so while
/// `node_host` still exists the two never name the same core.
const OWN_GENERATIONS: u64 = 1 << 32;
// Above main's (counted in u32 in any real run), and exact as a JavaScript number, which main and the page read.
const _: () = assert!(OWN_GENERATIONS > u32::MAX as u64 && OWN_GENERATIONS < 1 << 53);
static NEXT_OWN: AtomicU64 = AtomicU64::new(OWN_GENERATIONS);

/// What no core inherits from the shell's environment: a Momo session's control endpoints the app may have been launched
/// from (`withoutControlEnv`, `src/main/control-socket/env.ts`) and the endpoints and profile each start names afresh.
/// The comparison ignores case, as Windows' variables do.
const NOT_INHERITED: [&str; 11] = [
    "MOMO_SOCKET",
    "MOMO_CONTROL_DIR",
    "MOMO_CONTROL_OFF",
    "MOMO_CLI_COMMAND",
    "MOMO_SESSION_LEASE",
    "MOMO_HUB",
    "MOMO_HUB_TOKEN",
    "MOMO_CLIENTS",
    "MOMO_CLIENTS_TOKEN",
    "MOMO_SHELL_TOKEN",
    "MOMO_LEFT_BEHIND",
];

/// A new private place for a core's clients listener, as main's `place("clients")`: on POSIX a socket `s` in a folder
/// only this user may open (0700), on Windows a pipe whose name nobody can guess; the token proves a connection either way.
struct Place {
    address: String,
    token: String,
    folder: Option<PathBuf>,
}

fn random_hex(bytes: usize) -> io::Result<String> {
    let mut random = vec![0u8; bytes];
    getrandom::fill(&mut random).map_err(io::Error::other)?;
    Ok(random.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn place(name: &str, tmp: &Path) -> io::Result<Place> {
    let token = random_hex(24)?;
    if cfg!(windows) {
        let _ = tmp;
        return Ok(Place {
            address: format!(r"\\.\pipe\momo-{name}-{}", random_hex(16)?),
            token,
            folder: None,
        });
    }
    let folder = tmp.join(format!("momo-{name}-{}", random_hex(6)?));
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(&folder)?;
    Ok(Place {
        address: folder.join("s").to_string_lossy().into_owned(),
        token,
        folder: Some(folder),
    })
}

/// Socket folders of the shell's own cores, removed when their core ends.
static OWN_PLACES: Mutex<Option<HashMap<u64, PathBuf>>> = Mutex::new(None);

fn forget_place(generation: u64) {
    let folder = OWN_PLACES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_mut()
        .and_then(|places| places.remove(&generation));
    if let Some(folder) = folder {
        let _ = std::fs::remove_dir_all(folder);
    }
}

/// `core.start`'s params for a core the shell starts: the shell's own environment less `NOT_INHERITED`, then the
/// clients endpoint (`core_ipc` connects there once the core is ready), `MOMO_LEFT_BEHIND` and `MOMO_USER_DATA` under
/// `user_data`, as main names them. No hub: its only client is main, and the core listens there only when named.
fn own_start_params(
    generation: u64,
    binary: &Path,
    cwd: &Path,
    user_data: &Path,
    inherited: impl IntoIterator<Item = (String, String)>,
    clients: &Place,
) -> Value {
    let mut env: Map<String, Value> = inherited
        .into_iter()
        .filter(|(key, _)| {
            !NOT_INHERITED
                .iter()
                .any(|name| name.eq_ignore_ascii_case(key))
                && !key.eq_ignore_ascii_case("MOMO_USER_DATA")
        })
        .map(|(key, value)| (key, Value::String(value)))
        .collect();
    let path = |path: &Path| Value::String(path.to_string_lossy().into_owned());
    env.insert("MOMO_CLIENTS".into(), clients.address.clone().into());
    env.insert("MOMO_CLIENTS_TOKEN".into(), clients.token.clone().into());
    env.insert(
        "MOMO_LEFT_BEHIND".into(),
        path(&user_data.join("left-behind-worktrees.json")),
    );
    env.insert("MOMO_USER_DATA".into(), path(user_data));
    json!({
        "generation": generation,
        "binary": path(binary),
        "cwd": path(cwd),
        "env": env,
    })
}

/// Starts a core without Node: `binary` (the app's `momo-bin/momo-core`) in `cwd`, for the profile at `user_data`, with
/// the shell's environment. `core_ipc` connects once the owner answers; `reply` gets the owner's answer. The generation
/// it started, or why no start was asked (no private place for the endpoint).
#[allow(dead_code)] // B4 (#361) calls it when it deletes node_host.
pub(crate) fn start_own(
    binary: &Path,
    cwd: &Path,
    user_data: &Path,
    reply: owner::Reply,
) -> io::Result<u64> {
    let clients = place("clients", &std::env::temp_dir())?;
    let generation = NEXT_OWN.fetch_add(1, Ordering::Relaxed);
    let params = own_start_params(
        generation,
        binary,
        cwd,
        user_data,
        std::env::vars_os()
            .filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?))),
        &clients,
    );
    if let Some(folder) = clients.folder {
        OWN_PLACES
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_or_insert_with(HashMap::new)
            .insert(generation, folder);
    }
    let reply: owner::Reply = Box::new(move |result| {
        if result.is_err() {
            forget_place(generation);
        }
        reply(result);
    });
    if !start(&params, reply) {
        forget_place(generation);
    }
    Ok(generation)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clients() -> Place {
        Place {
            address: "/tmp/momo-clients-x/s".into(),
            token: "t0k".into(),
            folder: None,
        }
    }

    #[test]
    fn a_core_the_shell_starts_gets_main_s_environment_without_node() {
        let inherited = [
            ("PATH", "/usr/bin"),
            ("HOME", "/Users/a"),
            ("momo_socket", "/tmp/session.sock"),
            ("MOMO_SESSION_LEASE", "lease"),
            ("MOMO_HUB", "/tmp/old-hub"),
            ("MOMO_HUB_TOKEN", "old"),
            ("MOMO_CLIENTS", "/tmp/old-clients"),
            ("MOMO_USER_DATA", "/elsewhere"),
            ("MOMO_SHELL_TOKEN", "shell"),
        ]
        .map(|(key, value)| (key.to_owned(), value.to_owned()));
        let params = own_start_params(
            OWN_GENERATIONS,
            Path::new("/app/momo-bin/momo-core"),
            Path::new("/"),
            Path::new("/profile"),
            inherited,
            &clients(),
        );
        assert_eq!(
            params,
            json!({
                "generation": OWN_GENERATIONS,
                "binary": "/app/momo-bin/momo-core",
                "cwd": "/",
                "env": {
                    "PATH": "/usr/bin",
                    "HOME": "/Users/a",
                    "MOMO_CLIENTS": "/tmp/momo-clients-x/s",
                    "MOMO_CLIENTS_TOKEN": "t0k",
                    "MOMO_LEFT_BEHIND": Path::new("/profile").join("left-behind-worktrees.json").to_string_lossy(),
                    "MOMO_USER_DATA": "/profile",
                },
            })
        );
        // The same fields `start` reads to hand the endpoint to core_ipc and the owner reads to spawn.
        assert_eq!(params["env"]["MOMO_CLIENTS"], "/tmp/momo-clients-x/s");
        assert_eq!(params["env"]["MOMO_CLIENTS_TOKEN"], "t0k");
    }

    #[test]
    fn a_clients_place_is_private_and_new_each_time() {
        let tmp = tempfile::tempdir().unwrap();
        let a = place("clients", tmp.path()).unwrap();
        let b = place("clients", tmp.path()).unwrap();
        assert_ne!(a.address, b.address);
        assert_ne!(a.token, b.token);
        assert_eq!(a.token.len(), 48);
        if cfg!(windows) {
            assert!(a.address.starts_with(r"\\.\pipe\momo-clients-"));
            assert!(a.folder.is_none());
        } else {
            let folder = a.folder.unwrap();
            assert_eq!(Path::new(&a.address), folder.join("s"));
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = std::fs::metadata(&folder).unwrap().permissions().mode();
                assert_eq!(mode & 0o777, 0o700);
            }
            OWN_PLACES
                .lock()
                .unwrap()
                .get_or_insert_with(HashMap::new)
                .insert(u64::MAX, folder.clone());
            forget_place(u64::MAX);
            assert!(!folder.exists());
        }
    }
}
