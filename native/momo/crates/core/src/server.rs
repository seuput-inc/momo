//! Methods and dispatch. A handler is an async function from a request's params (and its `bin` tail) to a result or
//! a coded error. Requests run concurrently and are answered in completion order; when input ends the server cancels
//! the ones in flight and waits for them. A `{"cancel": id}` frame stops the request `id` where its handler looks
//! (every git it runs, `Scope`), and a request answers only once every process it started has ended. What a request
//! leaves running on purpose (a watch) reports through `Events` and ends with the process.

use momo_base::relock::Relock;
use std::collections::HashMap;
use std::io;
use std::sync::{Arc, LazyLock, Mutex};

use serde::Serialize;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::Semaphore;

pub use momo_base::server::*;

/// Check the running item and cancel it in the same turn on setup's queue.
pub(crate) fn cancel_running_gh(tools: &crate::tools::Tools) -> bool {
    let running = tools
        .setup
        .borrow()
        .items
        .iter()
        .any(|item| item.id == "gh" && item.phase == "running");
    running && tools.queue.cancel()
}

/// Every method the core serves.
pub fn registry() -> Registry {
    let mut registry = Registry::default();
    crate::disk::history_usage::set_default_journals(|| {
        crate::accounts::shared_registry()
            .user_data()
            .join("agent-journals")
    });
    crate::run::set_spawn_env(|| Box::pin(crate::tools::ipc::spawn_env_map(false)));
    crate::gh::auth::natives::install(crate::gh::auth::natives::Natives {
        broadcast: crate::pages::broadcast,
        authenticated: crate::hub::desktop::home_repo::github_authenticated,
        find_gh: || Box::pin(crate::tools::env::resolve_bin("gh")),
        find_git: || Box::pin(crate::tools::env::usable_git()),
        install_gh: || Box::pin(crate::tools::ipc::install_gh_for_connection()),
    });
    crate::run::set_shell_spawn_env(|| Box::pin(crate::tools::env::shell_spawn_env()));
    crate::run::set_find_on_path(crate::tools::spawn::find_on_path);
    crate::hub::install();
    crate::tailscale::install_mobile_prefs(crate::tailscale::MobilePrefs {
        get: crate::prefs::get,
        put: |file, key, value| match value {
            Some(value) => crate::prefs::update(file, key, |_| Some(value)).map(|_| ()),
            None => crate::prefs::delete_and_notify(file, key),
        },
    });
    momo_remote::hooks::install(momo_remote::hooks::Hooks {
        feed_remote: crate::pool::feed_remote_hook,
        device_session_files: crate::pool::device_session_files,
        main_reads_whole: crate::pool::main_reads_whole,
        clear_deleted: crate::sessions::deleted::forget,
        pref: |file, key| crate::prefs::get(file, key).ok().flatten(),
        set_pref: |file, key, value| crate::prefs::update(file, key, |_| Some(value)).map(|_| ()),
        flush_prefs: || crate::prefs::flush(std::time::Duration::from_secs(2)),
    });
    registry.add("core.echo", |call| Box::pin(echo(call)));
    registry.add("desktop.quitCheck", |call| {
        #[derive(serde::Deserialize)]
        struct Request {
            file: String,
        }
        Box::pin(async move {
            let Request { file } = call.params()?;
            let resumes = on_pool(
                move || crate::prefs::get(&file, "resumeInterrupted"),
                "Cannot read quit preferences",
            )
            .await??
                != Some(serde_json::Value::Bool(false));
            Reply::json(&crate::pool::desktop_quit_check(resumes).await?)
        })
    });
    registry.add("desktop.finalize", |call| {
        Box::pin(async move {
            crate::pool::freeze_desktop(&call.events).await?;
            crate::pool::finalize_worktrees(call).await?;
            Reply::json(&())
        })
    });
    registry.add("desktop.teardown", |call| {
        // The shell keeps this connection (including its port and the terminal worker) alive
        // through window closes and the last flush. Do not run the connection's EOF cleanup here.
        Box::pin(async move {
            crate::pool::freeze_desktop(&call.events).await?;
            let closing = close_background(&call.events).await;
            closing.await?;
            Reply::json(&())
        })
    });
    registry.add("desktop.settle", |call| {
        Box::pin(async move {
            crate::stock::close_all(&call.events).await;
            crate::web::store::flush_all().await;
            on_pool(
                || {
                    let usage = crate::usage::book::flush();
                    crate::remote::store::flush();
                    crate::prefs::flush(std::time::Duration::from_secs(2));
                    usage
                },
                "Cannot flush desktop stores",
            )
            .await??;
            Reply::json(&())
        })
    });
    crate::accounts::register(&mut registry);
    crate::agent::ipc::register(&mut registry);
    crate::agent::cli_manager::ipc::register(&mut registry);
    crate::tools::runner::install_memory();
    crate::aimemory::register(&mut registry);
    crate::app_update::register(&mut registry);
    crate::archive::register(&mut registry);
    crate::browsers::register(&mut registry);
    crate::clock::register(&mut registry);
    crate::disk::register(&mut registry);
    crate::draft_pictures::register(&mut registry);
    crate::ext::register(&mut registry);
    crate::fs::register(&mut registry);
    crate::git::register(&mut registry);
    crate::gh::register(&mut registry);
    registry.add("gh.authClose", |call| {
        crate::gh::auth::close(&call.events);
        at_once(Reply::json(&()))
    });
    registry.add("gh.authBind", |call| {
        at_once(crate::gh::auth::bind(call, || {
            crate::hub::post(|| {
                if let Some(tools) = crate::tools::active_instance() {
                    cancel_running_gh(&tools);
                }
            })
        }))
    });
    crate::glab::register(&mut registry);
    crate::keepawake::register(&mut registry);
    crate::hub::desktop::register_awake(&mut registry);
    crate::notebook::register(&mut registry);
    crate::logs::register(&mut registry);
    crate::mcp_hub::register(&mut registry);
    crate::memory::register(&mut registry);
    crate::memsync::register(&mut registry);
    crate::models::register(&mut registry);
    crate::omp::register(&mut registry);
    crate::pool::register(&mut registry);
    crate::prefs::register(&mut registry);
    crate::profiles::ipc::register(&mut registry);
    crate::procs::register(&mut registry);
    crate::proxy::register(&mut registry);
    crate::remote::register(&mut registry);
    crate::remotebytes::register(&mut registry);
    crate::repo_images::register(&mut registry);
    crate::resume::register(&mut registry);
    crate::routines::register(&mut registry);
    crate::schedules::register(&mut registry);
    crate::sessions::register(&mut registry);
    crate::setup::register(&mut registry);
    crate::tools::env::register(&mut registry);
    crate::control::register(&mut registry);
    crate::tailscale::register(&mut registry);
    crate::termhistory::register(&mut registry);
    crate::trackers::register(&mut registry);
    crate::transcription_target::register(&mut registry);
    crate::ssh::register(&mut registry);
    crate::stats::register(&mut registry);
    crate::stock::set_runtime(crate::tools::env::stock_package, || {
        Box::pin(async { crate::tools::ipc::system_omp().await.map(|omp| omp.bin) })
    });
    crate::stock::register(&mut registry);
    crate::update_feed::register(&mut registry);
    crate::upkeep::register(&mut registry);
    crate::usage::register(&mut registry);
    crate::care::register(&mut registry);
    crate::sidecar::register(&mut registry);
    crate::ipc::register(&mut registry);
    crate::visuals::register(&mut registry);
    crate::browsing::register(&mut registry);
    crate::web_peek::register(&mut registry);
    crate::worktree_prompts::register(&mut registry);
    crate::web::bytes::register(&mut registry);
    crate::web::host::register(&mut registry);
    crate::web::ipc::register(&mut registry);
    crate::web::router::register(&mut registry);
    crate::web::store::register(&mut registry);
    crate::agentctl::register(&mut registry);
    registry.add("agentControl.spawnFolder", |call| {
        Box::pin(crate::agentctl::spawn_folder::handle(call, local_tab_cwd))
    });
    crate::ports::register(&mut registry);
    crate::hub::desktop::install(&registry);
    registry
}

async fn local_tab_cwd(win: i64, tab: String) -> Result<Option<String>, Fault> {
    match crate::pool::ipc_workspace(win, Some(tab)).await? {
        crate::ipc::fs::Workspace::Local(cwd) => Ok(cwd),
        crate::ipc::fs::Workspace::Remote { .. } => Err(Fault::new(
            "spawn_folder",
            "The caller's folder is on another device.",
        )),
    }
}

/// Serves requests from `input`, answering on `output`, until `input` ends ([`momo_base::server::serve`]): main's
/// connection, with what every subsystem of the core closes when it ends.
pub async fn serve<R, W>(input: R, output: W, registry: Registry) -> io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    serve_as(input, output, registry, Peer::Main).await
}

/// `serve` for `peer` ([`momo_base::server::serve_as`]); the core's owner's connection gets the page pushes.
pub async fn serve_as<R, W>(
    input: R,
    output: W,
    mut registry: Registry,
    peer: Peer,
) -> io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    registry.set_owner(crate::pages::attach);
    registry.set_ending(Ending {
        first: |events| Box::pin(close_first(events)),
        again: |events| Box::pin(close_again(events)),
    });
    momo_base::server::serve_as(input, output, registry, peer).await
}

/// Stop the connection's producers and commit its schedule journal. An orderly native quit
/// joins the lid restoration and MCP host during settle. EOF joins them after in-flight calls.
async fn close_background(ending: &Events) -> Closing<'_, Result<(), Fault>> {
    let deadline = crate::hub::desktop::log_deadline();
    crate::hub::desktop::close(ending, deadline).await;
    crate::git::admission::close_all(ending);
    // A timed-out append can still own the folds lock. Never block the
    // runtime on that lock, even when another connection is the one ending.
    let logs = ending.clone();
    let flush = tokio::task::spawn_blocking(move || crate::logs::close_all(&logs));
    if tokio::time::timeout_at(deadline, flush).await.is_err() {
        eprintln!("momo-core: runtime log flush timed out");
    }
    let lid_closed = crate::keepawake::close_connection(ending);
    let mcp_hub_closed = crate::mcp_hub::close_all(ending);
    crate::control::close_all(ending).await;
    crate::ssh::close_all(ending);
    crate::schedules::close_all(ending).await;
    crate::aimemory::service::close_all(ending);
    crate::stats::close_all(ending).await;
    crate::gh::auth::close(ending);
    Box::pin(async move {
        let lid = lid_closed.await;
        mcp_hub_closed.await;
        lid
    })
}

/// What every subsystem closes once a connection's input ended (listeners outlive their starting request, not the
/// input); answers what the end awaits after every request ended. The connection's ports close first: nobody is left
/// to answer an ask on them, so a teardown step that asks (the desktop's keep-awake letting go of its blockers) fails
/// at once (`port_closed`) instead of waiting out its bound while the owner's `STOP_KILL` runs. `desktop.teardown`
/// keeps them: the shell is still there to answer.
pub(crate) async fn close_first(ending: &Events) -> Closing<'_, ()> {
    crate::ports::close_all(ending);
    let closing = close_background(ending).await;
    crate::stock::close_all(ending).await;
    crate::sidecar::close_all(ending).await;
    Box::pin(async move {
        let _ = closing.await;
        crate::web::store::flush_all().await;
    })
}

/// Checked again as each request in flight ends, including one that was still binding a listener when the input ended.
/// Its ports close first, as in `close_first`.
async fn close_again(ending: &Events) {
    crate::ports::close_all(ending);
    crate::hub::desktop::close(ending, crate::hub::desktop::log_deadline()).await;
    crate::control::close_all(ending).await;
    crate::ssh::close_all(ending);
    crate::schedules::close_all(ending).await;
    crate::aimemory::service::close_all(ending);
    crate::gh::auth::close(ending);
    crate::stock::close_all(ending).await;
    crate::sidecar::close_all(ending).await;
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct EchoParams {
    #[serde(default)]
    value: serde_json::Value,
    wait_for: Option<String>,
    release: Option<String>,
}

#[derive(Serialize)]
struct EchoResult {
    value: serde_json::Value,
}

/// Named gates for `core.echo`: a `release` opens one for exactly one `waitFor`, in either order.
fn gate(name: &str) -> Arc<Semaphore> {
    static GATES: LazyLock<Mutex<HashMap<String, Arc<Semaphore>>>> =
        LazyLock::new(Default::default);
    let mut gates = GATES.relock();
    Arc::clone(
        gates
            .entry(name.to_owned())
            .or_insert_with(|| Arc::new(Semaphore::new(0))),
    )
}

/// The wire's own check: answers `value` and the `bin` tail it was given. `waitFor` holds the answer until another
/// request `release`s that name, or until the request is cancelled, which is how the plumbing tests get answers out
/// of order and cancellations without timing.
async fn echo(call: Call) -> Result<Reply, Fault> {
    let params: EchoParams = call.params()?;
    if let Some(name) = &params.release {
        gate(name).add_permits(1);
    }
    if let Some(name) = &params.wait_for {
        let gate = gate(name);
        tokio::select! {
            permit = gate.acquire() => permit
                .map_err(Fault::internal)?
                .forget(),
            () = call.scope.on_cancel() => return Err(Fault::cancelled()),
        }
    }
    let reply = Reply::json(&EchoResult {
        value: params.value,
    })?;
    Ok(match call.bin {
        Some(bin) => reply.with_bin(bin),
        None => reply,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{
        AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf,
    };

    type Lines = tokio::io::BufReader<ReadHalf<DuplexStream>>;

    async fn start(
        registry: Registry,
    ) -> (
        Lines,
        WriteHalf<DuplexStream>,
        tokio::task::JoinHandle<io::Result<()>>,
    ) {
        let (client, server_io) = tokio::io::duplex(1 << 16);
        let (server_read, server_write) = tokio::io::split(server_io);
        let server = tokio::spawn(serve(server_read, server_write, registry));
        let (client_read, client_write) = tokio::io::split(client);
        let mut lines = tokio::io::BufReader::new(client_read);
        let mut line = String::new();
        lines.read_line(&mut line).await.unwrap();
        assert!(
            line.starts_with("{\"event\":\"ready\",\"data\":{\"version\":"),
            "{line}"
        );
        (lines, client_write, server)
    }

    /// The next frame, past the disk-full list every main connection hears first.
    async fn next(lines: &mut Lines) -> serde_json::Value {
        loop {
            let mut line = String::new();
            lines.read_line(&mut line).await.unwrap();
            let frame = serde_json::from_str(&line).unwrap();
            if !crate::disk::full::is_state(&frame) {
                return frame;
            }
        }
    }

    #[tokio::test]
    async fn answers_in_completion_order_and_ends_with_its_input() {
        let (mut lines, mut client_write, server) = start(registry()).await;
        client_write
            .write_all(b"{\"id\":1,\"method\":\"core.echo\",\"params\":{\"value\":1,\"waitFor\":\"unit\"}}\n")
            .await
            .unwrap();
        client_write
            .write_all(b"{\"id\":2,\"method\":\"core.echo\",\"params\":{\"value\":2,\"release\":\"unit\"},\"bin\":3}\nxyz")
            .await
            .unwrap();
        client_write
            .write_all(b"garbage\n{\"id\":3,\"method\":\"nope\"}\n")
            .await
            .unwrap();
        let mut answers = Vec::new();
        for _ in 0..3 {
            let head = next(&mut lines).await;
            if head["bin"] == 3 {
                let mut bin = [0; 3];
                lines.read_exact(&mut bin).await.unwrap();
                assert_eq!(&bin, b"xyz");
            }
            answers.push(head);
        }
        let position = |id: u64| answers.iter().position(|a| a["id"] == id).unwrap();
        assert!(position(2) < position(1), "{answers:?}");
        assert_eq!(answers[position(1)]["result"]["value"], 1);
        assert_eq!(answers[position(3)]["error"]["code"], "unknown_method");
        client_write.shutdown().await.unwrap();
        drop(client_write);
        server.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn large_ipc_and_relay_frames_decode_in_order_off_the_reader() {
        // The read loop and the answer tasks share this single-threaded runtime. The
        // synchronous prefix of a heavy handler must run elsewhere, including for pushes.
        fn started(events: &Events, params: &serde_json::value::RawValue) {
            let payload: String = serde_json::from_str(params.get()).unwrap();
            events.send(
                "started",
                &(payload.len(), format!("{:?}", std::thread::current().id())),
            );
        }
        let reader = format!("{:?}", std::thread::current().id());
        let mut methods = Registry::default();
        for method in ["ipc.call", "preview.localRelayEvent"] {
            methods.add(method, |call| {
                started(&call.events, &call.params);
                at_once(Reply::json(&()))
            });
        }
        methods.add_push("remotebytes.relaySend", |push| {
            started(&push.events, &push.params);
        });
        let (mut lines, mut client, server) = start(methods).await;
        let size = 1024 * 1024;
        let frames = [
            (r#""id":1,"method":"ipc.call""#, size),
            (r#""id":2,"method":"preview.localRelayEvent""#, size + 1),
            (r#""push":"remotebytes.relaySend""#, size + 2),
            (r#""id":3,"method":"ipc.call""#, 4),
        ];
        for (fields, len) in frames {
            let line = format!("{{{fields},\"params\":\"{}\"}}\n", "x".repeat(len));
            client.write_all(line.as_bytes()).await.unwrap();
        }
        let mut starts = Vec::new();
        for _ in 0..7 {
            let frame = next(&mut lines).await;
            if frame["event"] == "started" {
                starts.push(frame["data"].clone());
            } else {
                assert_eq!(frame["ok"], true);
            }
        }
        client.shutdown().await.unwrap();
        server.await.unwrap().unwrap();
        assert_eq!(starts.len(), frames.len());
        for (start, (_, len)) in starts.iter().zip(frames) {
            assert_eq!(start[0], len);
            assert_eq!(start[1] == reader, len < size);
        }
    }

    #[tokio::test]
    async fn a_relay_waiting_for_the_network_does_not_hold_up_other_ipc() {
        use std::time::Duration;
        use tokio::time::timeout;

        let limit = Duration::from_secs(5);
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let target = format!("ws://{}/", listener.local_addr().unwrap());
        let (mut lines, mut client, server) = start(registry()).await;
        let open = serde_json::json!({
            "id": 1, "method": "remotebytes.relayOpen",
            "params": {"socket": 758, "target": target}
        });
        client
            .write_all(format!("{open}\n").as_bytes())
            .await
            .unwrap();
        // Accept without replying to the WebSocket handshake. Both the socket table
        // and the local relay checkpoint must be usable while that request is pending.
        let (_connection, _) = timeout(limit, listener.accept()).await.unwrap().unwrap();
        client.write_all(
            b"{\"push\":\"remotebytes.relayClose\",\"params\":{\"socket\":758}}\n\
              {\"id\":2,\"method\":\"preview.localRelayEvent\",\"params\":{\"binding\":\"gone\",\"tab\":758,\"method\":\"Runtime.consoleAPICalled\"}}\n\
              {\"id\":3,\"method\":\"core.echo\",\"params\":{\"value\":42}}\n",
        ).await.unwrap();
        let mut answers = timeout(limit, async {
            [next(&mut lines).await, next(&mut lines).await]
        })
        .await
        .expect("IPC stalled behind the WebSocket handshake");
        answers.sort_by_key(|a| a["id"].as_u64());
        assert_eq!(answers[0]["id"], 2);
        assert_eq!(answers[0]["ok"], true);
        assert_eq!(answers[1]["result"]["value"], 42);
        client.write_all(b"{\"cancel\":1}\n").await.unwrap();
        assert_eq!(next(&mut lines).await["error"]["code"], "relay_unavailable");
        client.shutdown().await.unwrap();
        server.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn direct_page_answers_carry_the_push_sequence_on_success_and_refusal() {
        let mut methods = Registry::default();
        methods.add("ipc.call", |call| {
            Box::pin(async move {
                if call.params::<bool>()? {
                    Reply::json(&42)
                } else {
                    Err(Fault::new("refused", "refused"))
                }
            })
        });
        let (mut lines, mut client, server) = start(methods).await;
        for ok in [true, false] {
            let request = format!("{{\"id\":1,\"method\":\"ipc.call\",\"params\":{ok}}}\n");
            client.write_all(request.as_bytes()).await.unwrap();
            let answer = next(&mut lines).await;
            assert_eq!(answer["ok"], ok);
            assert!(answer["pushed"].is_u64());
        }
        client.shutdown().await.unwrap();
        server.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn a_cancel_frame_stops_its_request_and_no_other() {
        let (mut lines, mut client_write, server) = start(registry()).await;
        client_write
            .write_all(b"{\"id\":1,\"method\":\"core.echo\",\"params\":{\"waitFor\":\"cancel-unit\"}}\n{\"id\":2,\"method\":\"core.echo\",\"params\":{\"value\":2,\"waitFor\":\"cancel-other\"}}\n{\"cancel\":9}\n{\"cancel\":1}\n")
            .await
            .unwrap();
        let first = next(&mut lines).await;
        assert_eq!(first["id"], 1);
        assert_eq!(first["error"]["code"], "cancelled");
        client_write
            .write_all(b"{\"cancel\":1}\n{\"id\":3,\"method\":\"core.echo\",\"params\":{\"release\":\"cancel-other\"}}\n")
            .await
            .unwrap();
        let mut ids = [next(&mut lines).await, next(&mut lines).await];
        ids.sort_by_key(|answer| answer["id"].as_u64());
        assert_eq!(ids[0]["result"]["value"], 2);
        assert_eq!(ids[1]["id"], 3);
        client_write.shutdown().await.unwrap();
        drop(client_write);
        server.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn input_eof_cancels_every_outstanding_request() {
        use std::time::Duration;

        let (mut lines, mut client_write, server) = start(registry()).await;
        client_write
            .write_all(b"{\"id\":1,\"method\":\"core.echo\",\"params\":{\"waitFor\":\"eof-held\"}}\n{\"id\":2,\"method\":\"core.echo\",\"params\":{\"value\":\"ready\"}}\n")
            .await
            .unwrap();
        assert_eq!(next(&mut lines).await["id"], 2);
        client_write.shutdown().await.unwrap();
        drop(client_write);
        let answer = tokio::time::timeout(Duration::from_secs(5), next(&mut lines)).await;
        if answer.is_err() {
            server.abort();
        } else {
            server.await.unwrap().unwrap();
        }
        let answer = answer.expect("EOF did not cancel the outstanding request");
        assert_eq!(answer["id"], 1);
        assert_eq!(answer["error"]["code"], "cancelled");
    }

    #[test]
    fn eof_child_process() {
        use std::io::{Read, Write};

        let Ok(address) = std::env::var("MOMO_TEST_EOF_CHILD") else {
            return;
        };
        let mut socket = std::net::TcpStream::connect(address).unwrap();
        socket.write_all(b"r").unwrap();
        let _ = socket.read(&mut [0]);
    }

    #[tokio::test]
    async fn input_eof_cancels_a_running_child_and_waits_for_its_exit() {
        use std::collections::BTreeMap;
        use std::time::Duration;

        use crate::run::{Exec, Opts, Runner};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let mut env: BTreeMap<String, String> = std::env::vars().collect();
        env.insert(
            "MOMO_TEST_EOF_CHILD".into(),
            listener.local_addr().unwrap().to_string(),
        );
        let mut registry = Registry::default();
        registry.add("test.run", |call| {
            Box::pin(async move {
                let runner: Runner = call.params()?;
                Exec::new(runner, call.scope, "git")
                    .run(".", &[], Opts::default())
                    .await?;
                Reply::json(&())
            })
        });
        let (mut lines, mut client_write, server) = start(registry).await;
        let request = serde_json::json!({
            "id": 1,
            "method": "test.run",
            "params": {
                "bin": std::env::current_exe().unwrap(),
                "args": ["--exact", "server::tests::eof_child_process", "--nocapture"],
                "env": env,
                "timeoutMs": 600_000,
                "maxBytes": 1024
            }
        });
        client_write
            .write_all(format!("{request}\n").as_bytes())
            .await
            .unwrap();
        let (mut child, _) = tokio::time::timeout(Duration::from_secs(15), listener.accept())
            .await
            .expect("child did not connect")
            .unwrap();
        let mut byte = [0];
        child.read_exact(&mut byte).await.unwrap();
        assert_eq!(byte, *b"r");
        client_write.shutdown().await.unwrap();
        drop(client_write);

        let answer = tokio::time::timeout(Duration::from_secs(10), next(&mut lines)).await;
        if answer.is_err() {
            drop(child);
            server.await.unwrap().unwrap();
            panic!("EOF did not cancel the running child");
        }
        let answer = answer.unwrap();
        assert_eq!(answer["id"], 1);
        assert_eq!(answer["error"]["code"], "cancelled");
        let ended = child.read(&mut byte).await;
        assert!(
            matches!(&ended, Ok(0))
                || matches!(&ended, Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset),
            "child still holds its socket: {ended:?}"
        );
        server.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn answers_only_once_what_the_request_left_running_has_ended() {
        static LEFT: LazyLock<Mutex<Option<tokio::sync::oneshot::Sender<()>>>> =
            LazyLock::new(Default::default);
        let mut registry = Registry::default();
        registry.add("test.leave", |call| {
            Box::pin(async move {
                let (finish, finished) = tokio::sync::oneshot::channel::<()>();
                *LEFT.lock().unwrap() = Some(finish);
                let scope = call.scope;
                tokio::spawn(async move {
                    let _ = finished.await;
                    drop(scope);
                });
                Reply::json(&"left")
            })
        });
        let (mut lines, mut client_write, server) = start(registry).await;
        client_write
            .write_all(b"{\"id\":1,\"method\":\"test.leave\"}\n")
            .await
            .unwrap();
        let answered =
            tokio::time::timeout(std::time::Duration::from_millis(200), next(&mut lines)).await;
        assert!(answered.is_err(), "answered while its task still ran");
        let finish = LEFT.lock().unwrap().take().unwrap();
        finish.send(()).unwrap();
        assert_eq!(next(&mut lines).await["result"], "left");
        client_write.shutdown().await.unwrap();
        drop(client_write);
        server.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn unrelated_client_eof_does_not_reap_active_cli_process_groups() {
        use crate::agent::backends::detect::{
            is_active_pgid_registered, register_active_pgid, unregister_active_pgid,
        };

        let sentinel_pgid: u32 = 999_888_777;
        register_active_pgid(sentinel_pgid);
        assert!(is_active_pgid_registered(sentinel_pgid));

        // Connect an unrelated client (`Peer::Other`), complete one ping, and hit EOF.
        let mut registry = Registry::default();
        registry.add("test.ping", |_call| {
            Box::pin(async { Reply::json(&"pong") })
        });
        let (server_read, mut client_write) = tokio::io::duplex(4096);
        let (client_read, server_write) = tokio::io::duplex(4096);
        let (client_read, _) = tokio::io::split(client_read);
        let server = tokio::spawn(serve_as(server_read, server_write, registry, Peer::Other));
        let mut lines = BufReader::new(client_read);
        let _ready = next(&mut lines).await;
        client_write
            .write_all(b"{\"id\":1,\"method\":\"test.ping\"}\n")
            .await
            .unwrap();
        assert_eq!(next(&mut lines).await["result"], "pong");
        client_write.shutdown().await.unwrap();
        drop(client_write);
        server.await.unwrap().unwrap();

        let still_registered = is_active_pgid_registered(sentinel_pgid);
        unregister_active_pgid(sentinel_pgid);
        assert!(
            still_registered,
            "unrelated client EOF must NOT terminate or clear active CLI process groups"
        );
    }
}
