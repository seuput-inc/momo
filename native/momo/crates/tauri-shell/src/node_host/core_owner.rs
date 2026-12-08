//! Main's core-owner connection (PROTOCOL.md › 12a), the Node-only half of the cores: the socket main connects to
//! (`facts.coreOwner`), its token check, the owner requests read from it and the `core.*` events written back
//! (`FRAMES`). The owner itself (`crate::cores`, linking `crates/core/src/owner.rs`) spawns the cores and holds their
//! stdio, apart from Node; `core.start` here hands each core's `MOMO_CLIENTS` endpoint to `core_ipc`. `node_host` binds
//! and serves the socket and puts its name in the facts.

use crate::core_ipc;
use crate::cores::{self, owner};
use serde_json::{Value, json};
use shell_core::conn;
use std::path::Path;

/// Main's connection to the core owner, while one is open: where the owner's events go.
static FRAMES: std::sync::Mutex<Option<owner::Frames>> = std::sync::Mutex::new(None);

/// The cores' events after the shell has seen them (`cores::forward_events`): written to main's connection, if open.
fn forward(event: &str, data: Value) {
    let frames = FRAMES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(frames) = frames.as_ref() {
        let _ = frames.send(Some(owner::event(event, data)));
    }
}

/// Serves main's core-owner connection (PROTOCOL.md › 12a): its first line is the host token, then owner requests, one
/// JSON object per line. Main sends them from a worker thread, which a main thread blocked in a hub wait cannot hold
/// back. Intercepts `core.start` to hand each core's `MOMO_CLIENTS` endpoint to `core_ipc` without modifying
/// `owner.rs`. The connection's end (main exited) ends every core.
fn serve_lines(input: impl std::io::BufRead, frames: &owner::Frames) {
    let owner = cores::owner();
    for line in input.lines() {
        let Ok(line) = line else { break };
        let Ok(request) = serde_json::from_str::<Value>(line.trim_end()) else {
            eprintln!("momo core owner: skipped a line that is not a request");
            continue;
        };
        let id = request["id"].clone();
        let method = request["method"].as_str().unwrap_or_default();
        let params = &request["params"];
        let start_info = if method == "core.start" {
            let generation = params["generation"].as_u64();
            let address = params["env"]["MOMO_CLIENTS"].as_str().map(str::to_owned);
            let token = params["env"]["MOMO_CLIENTS_TOKEN"]
                .as_str()
                .map(str::to_owned);
            if let Some(generation) = generation {
                core_ipc::starting(generation);
            }
            generation.map(|g| (g, address, token))
        } else {
            None
        };
        let answer = frames.clone();
        let reply: owner::Reply = Box::new(move |result| {
            let ok = result.is_ok();
            let _ = answer.send(Some(match result {
                Ok(value) => json!({"id": id, "ok": true, "result": value}),
                Err((code, message)) => {
                    json!({"id": id, "ok": false, "error": {"code": code, "message": message}})
                }
            }));
            if let Some((generation, address, token)) = start_info {
                match (ok, address, token) {
                    (true, Some(address), Some(token)) => {
                        core_ipc::started(generation, address, token);
                    }
                    _ => core_ipc::ended(generation),
                }
            }
        });
        if !owner.handle(method, params, reply) {
            let _ = frames.send(Some(json!({
                "id": request["id"],
                "ok": false,
                "error": {"code": "unsupported", "message": format!("unknown method {method}")},
            })));
        }
    }
}

fn serve(mut listener: conn::Listener, token: String) {
    std::thread::spawn(move || {
        loop {
            let Ok(conn) = listener.accept() else { return };
            let Ok(out) = conn.try_clone() else { continue };
            let mut input = std::io::BufReader::new(conn);
            let mut first = String::new();
            if std::io::BufRead::read_line(&mut input, &mut first).is_err()
                || first.trim_end() != token
            {
                continue;
            }
            let (frames, writer) = owner::writer(out);
            let set = |value| {
                *FRAMES
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = value;
            };
            set(Some(frames.clone()));
            serve_lines(input, &frames);
            set(None);
            core_ipc::reset();
            cores::end_all();
            let _ = frames.send(None);
            let _ = writer.join();
        }
    });
}

/// The core-owner socket's name for this process: a named pipe on Windows, a socket file under the temp dir on macOS.
fn socket_name(user_data: &Path, instance_name: &str, pid: u32) -> String {
    if cfg!(windows) {
        let _ = user_data;
        format!("{instance_name}-core-{pid}")
    } else {
        let _ = instance_name;
        shell_core::startup::unix_socket_path(
            user_data,
            &std::env::temp_dir(),
            &format!("core-{pid}"),
        )
        .display()
        .to_string()
    }
}

/// Binds this process's core-owner socket and serves it on its own thread; main's connection must open with `token`.
/// Returns the socket's name, which main reads as `facts.coreOwner`.
pub(super) fn bind(
    user_data: &Path,
    instance_name: &str,
    token: String,
) -> std::io::Result<String> {
    let socket = socket_name(user_data, instance_name, std::process::id());
    cores::forward_events(forward);
    serve(conn::Listener::bind(&socket)?, token);
    Ok(socket)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_core_owner_socket_is_named_per_process() {
        let user_data = Path::new("/tmp/momo-core-owner-test");
        let a = socket_name(user_data, "momo-instance", 41);
        assert_ne!(a, socket_name(user_data, "momo-instance", 42));
        if cfg!(windows) {
            assert_eq!(a, "momo-instance-core-41");
        } else {
            assert_eq!(
                a,
                shell_core::startup::unix_socket_path(user_data, &std::env::temp_dir(), "core-41")
                    .display()
                    .to_string()
            );
        }
    }
}
