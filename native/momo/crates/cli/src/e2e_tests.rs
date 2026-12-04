//! `run` end to end against a fake Momo on a real control socket (a Unix socket, or a named pipe on Windows): the
//! discovery commands, file inputs, `worktree ps|show` and the structured refusals.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::JoinHandle;

use serde_json::{Value, json};

use crate::args::{SPECS, local_spec, spec};
use crate::run::{Io, run};

type Reply = Box<dyn Fn(&Value) -> Vec<Value> + Send + 'static>;

struct Fake {
    dir: PathBuf,
    server: JoinHandle<Vec<Value>>,
}

fn fresh_dir(what: &str) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "momo-cli-{what}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Answers one request line: `hello` with the token, the rest with `reply`.
fn answer(text: &str, reply: &Reply, seen: &mut Vec<Value>) -> Vec<Value> {
    let request: Value = serde_json::from_str(text).unwrap();
    seen.push(request.clone());
    if request["method"] == "hello" {
        return vec![json!({ "id": request["id"], "ok": true, "result": {} })];
    }
    reply(&request)
}

fn publish(dir: &Path, socket: &str) {
    fs::write(
        dir.join("endpoint.json"),
        json!({ "version": 1, "socket": socket, "pid": std::process::id() }).to_string(),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(dir.join("token"))
            .and_then(|mut f| f.write_all(b"tok\n"))
            .unwrap();
    }
    #[cfg(windows)]
    fs::write(dir.join("token"), "tok\n").unwrap();
}

#[cfg(unix)]
fn serve(reply: Reply) -> Fake {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;
    let dir = fresh_dir("e2e");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    let socket = dir.join("s.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o600)).unwrap();
    publish(&dir, socket.to_str().unwrap());
    let server = std::thread::spawn(move || {
        let mut seen = Vec::new();
        let (stream, _) = listener.accept().unwrap();
        let mut writer = stream.try_clone().unwrap();
        for text in BufReader::new(stream).lines() {
            let Ok(text) = text else { break };
            for line in answer(&text, &reply, &mut seen) {
                if writeln!(writer, "{line}").is_err() {
                    break;
                }
            }
        }
        seen
    });
    Fake { dir, server }
}

#[cfg(windows)]
fn serve(reply: Reply) -> Fake {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::windows::named_pipe::ServerOptions;
    let dir = fresh_dir("e2e");
    let name = format!(
        r"\\.\pipe\momo-cli-test-{}",
        dir.file_name().unwrap().to_string_lossy()
    );
    publish(&dir, &name);
    let (ready, listening) = std::sync::mpsc::channel();
    let server = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .build()
            .unwrap();
        runtime.block_on(async move {
            let pipe = ServerOptions::new()
                .first_pipe_instance(true)
                .create(&name)
                .unwrap();
            ready.send(()).unwrap();
            pipe.connect().await.unwrap();
            let (read, mut write) = tokio::io::split(pipe);
            let mut lines = BufReader::new(read).lines();
            let mut seen = Vec::new();
            while let Ok(Some(text)) = lines.next_line().await {
                for line in answer(&text, &reply, &mut seen) {
                    if write
                        .write_all(format!("{line}\n").as_bytes())
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
            }
            seen
        })
    });
    listening.recv().unwrap();
    Fake { dir, server }
}

impl Fake {
    fn finish(self) -> Vec<Value> {
        let seen = self.server.join().unwrap();
        let _ = fs::remove_dir_all(&self.dir);
        seen
    }
}

struct Ran {
    code: i32,
    out: String,
    err: String,
}

impl Ran {
    fn json(&self) -> Value {
        serde_json::from_str(self.out.trim_end())
            .unwrap_or_else(|_| panic!("not JSON: {}", self.out))
    }
}

fn invoke(argv: &[&str], dir: &Path, cwd: &Path, env: &[(&str, &str)]) -> Ran {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let mut stdin: &[u8] = "줄 하나\r\n둘\r\n".as_bytes();
    let mut vars: HashMap<String, String> = env
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    vars.insert("MOMO_CONTROL_DIR".into(), dir.display().to_string());
    let argv: Vec<String> = argv.iter().map(|a| a.to_string()).collect();
    let code = run(
        &argv,
        &mut Io {
            stdout: &mut out,
            stderr: &mut err,
            stdin: &mut stdin,
            env: vars,
            platform: if cfg!(windows) {
                "win32"
            } else if cfg!(target_os = "macos") {
                "darwin"
            } else {
                "linux"
            },
            home: dir.to_path_buf(),
            cwd: cwd.display().to_string(),
            uid: crate::sys::uid(),
            exit_on_interrupt: false,
        },
    );
    Ran {
        code,
        out: String::from_utf8(out).unwrap(),
        err: String::from_utf8(err).unwrap(),
    }
}

fn tool_text(text: &str) -> Value {
    json!({ "text": text, "isError": false })
}

fn answered(request: &Value, result: Value) -> Vec<Value> {
    vec![json!({ "id": request["id"], "ok": true, "result": result })]
}

#[test]
fn agent_context_without_momo_is_the_parsers_own_schema() {
    let none = fresh_dir("none");
    let ran = invoke(&["agent-context", "--json"], &none, &none, &[]);
    assert_eq!(ran.code, 0, "{}", ran.err);
    let doc = ran.json();
    assert_eq!(doc["appConnected"], false);
    assert_eq!(doc["appReason"], "app_not_running");
    let commands = doc["commands"].as_array().unwrap();
    assert_eq!(
        commands.len(),
        SPECS.len() + momo_checks::cli::LOCAL_SPECS.len()
    );
    for command in commands {
        let name = command["name"].as_str().unwrap();
        let listed: Vec<String> = command["flags"]
            .as_array()
            .unwrap()
            .iter()
            .map(|flag| {
                flag["name"]
                    .as_str()
                    .unwrap()
                    .trim_start_matches("--")
                    .to_owned()
            })
            .collect();
        let parsed: Vec<String> = match (spec(name), local_spec(name)) {
            (Some(spec), _) => spec.flags.iter().map(|(f, _)| (*f).to_owned()).collect(),
            (None, Some(local)) => local.flags.iter().map(|(f, _)| (*f).to_owned()).collect(),
            _ => panic!("agent-context lists {name}, which nothing parses"),
        };
        assert_eq!(listed, parsed, "{name}");
    }
    let send = commands.iter().find(|c| c["name"] == "send").unwrap();
    let text_file = send["flags"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == "--text-file")
        .unwrap();
    assert_eq!(text_file["excludes"], json!(["MESSAGE"]));
    assert_eq!(text_file["file"]["replaces"], "MESSAGE");
    let item = commands.iter().find(|c| c["name"] == "item").unwrap();
    assert_eq!(item["scope"], "bot-only");
    let check = commands.iter().find(|c| c["name"] == "check").unwrap();
    assert_eq!(check["scope"], "offline");
    assert_eq!(doc["hostToolOnly"], json!(["momo_room"]));
    // One command by name or alias.
    let one = invoke(&["agent-context", "worktrees", "--json"], &none, &none, &[]).json();
    assert_eq!(one["commands"].as_array().unwrap().len(), 1);
    assert_eq!(
        one["commands"][0]["paths"],
        json!([["worktree", "ps"], ["worktree", "show"]])
    );
    let text = invoke(&["agent-context"], &none, &none, &[]);
    assert!(
        text.out.contains("[offline] momo skills list|get"),
        "{}",
        text.out
    );
    assert!(text.out.contains("Momo is not reachable (app_not_running)"));
    let _ = fs::remove_dir_all(&none);
}

#[test]
fn agent_context_adds_what_the_running_app_offers() {
    let fake = serve(Box::new(|request| {
        let text = match (request["tool"].as_str(), request["args"]["action"].as_str()) {
            (Some("momo_app_list"), _) => {
                "- theme.set [change] Set the theme.\n  args: {}\n- remote.devices [read] List devices."
            }
            (Some("momo_app"), Some("remote.devices")) => {
                "This computer: Desk\nhost d2: Mini Pro (offline)\ndevice p1: Phone (online)"
            }
            _ => "unexpected",
        };
        answered(request, tool_text(text))
    }));
    let dir = fake.dir.clone();
    let ran = invoke(&["agent-context", "--json"], &dir, &dir, &[]);
    let seen = fake.finish();
    assert_eq!(ran.code, 0, "{}", ran.err);
    let doc = ran.json();
    assert_eq!(doc["appConnected"], true);
    assert_eq!(
        doc["app"]["actions"],
        json!([{ "id": "theme.set", "tier": "change" }, { "id": "remote.devices", "tier": "read" }])
    );
    assert_eq!(doc["app"]["devices"]["thisComputer"], "Desk");
    assert_eq!(
        doc["app"]["devices"]["hosts"],
        json!([{ "id": "d2", "name": "Mini Pro", "state": "offline" }])
    );
    assert_eq!(doc["app"]["error"], Value::Null);
    // It only reads: the hello and the two listings.
    let tools: Vec<&str> = seen.iter().filter_map(|r| r["tool"].as_str()).collect();
    assert_eq!(tools, ["momo_app_list", "momo_app"]);
}

/// A brief as PowerShell or an editor on Windows saves it: a BOM, CRLF, Korean, quotes and shell metacharacters.
const BRIEF: &str = "작업: \"따옴표\" 'single' $env:PATH `backtick` & | > <\n  둘째 줄\n\n끝";

fn brief_file(dir: &Path) -> PathBuf {
    let file = dir.join("my brief (1).md");
    let mut bytes = vec![0xEF, 0xBB, 0xBF];
    bytes.extend(format!("{BRIEF}\n").replace('\n', "\r\n").as_bytes());
    fs::write(&file, bytes).unwrap();
    file
}

#[test]
fn file_flags_send_the_text_as_written_on_any_platform() {
    let fake = serve(Box::new(|request| {
        answered(
            request,
            if request["method"] == "send" {
                json!({ "receipt": "queued" })
            } else {
                tool_text("ok")
            },
        )
    }));
    let dir = fake.dir.clone();
    let file = brief_file(&dir);
    let file = file.to_str().unwrap();
    let ran = invoke(&["send", "s1", "--text-file", file], &dir, &dir, &[]);
    assert_eq!((ran.code, ran.out.as_str()), (0, "queued\n"), "{}", ran.err);
    let seen = fake.finish();
    assert_eq!(seen[1]["message"], BRIEF);

    for (argv, path) in [
        (
            vec!["bot", "hand", "Ops", "s1", "--text-file", "my brief (1).md"],
            ["args", "text"],
        ),
        (
            vec!["item", "comment", "3", "--text-file", "my brief (1).md"],
            ["args", "text"],
        ),
        (
            vec!["open", "--prompt-file", "my brief (1).md"],
            ["args", "message"],
        ),
        (
            vec!["report", "done", "--text-file", "my brief (1).md"],
            ["args", "text"],
        ),
    ] {
        let fake = serve(Box::new(|request| answered(request, tool_text("ok"))));
        let dir = fake.dir.clone();
        brief_file(&dir);
        // A relative path is read from the caller's folder.
        let ran = invoke(&argv, &dir, &dir, &[]);
        let seen = fake.finish();
        assert_eq!(ran.code, 0, "{argv:?}: {}", ran.err);
        assert_eq!(seen[1][path[0]][path[1]], BRIEF, "{argv:?}");
    }
    // `-` reads stdin the same way (CRLF read as LF).
    let fake = serve(Box::new(|request| answered(request, tool_text("ok"))));
    let dir = fake.dir.clone();
    let ran = invoke(
        &["item", "comment", "3", "--text-file", "-"],
        &dir,
        &dir,
        &[],
    );
    let seen = fake.finish();
    assert_eq!(ran.code, 0);
    assert_eq!(seen[1]["args"]["text"], "줄 하나\n둘");
}

#[test]
fn a_file_flag_beside_its_text_or_a_missing_file_is_refused_before_connecting() {
    let none = fresh_dir("refuse");
    let ran = invoke(
        &["send", "s1", "hi", "--text-file", "x.md", "--json"],
        &none,
        &none,
        &[],
    );
    assert_eq!(ran.code, 2);
    let error = &ran.json()["error"];
    assert_eq!(error["code"], "usage");
    assert_eq!(error["reason"], "bad_arguments");
    assert_eq!(
        error["message"],
        "MESSAGE and --text-file exclude each other"
    );
    assert_eq!(
        error["nextSteps"][0]["argv"],
        json!(["momo", "help", "send"])
    );
    let ran = invoke(
        &["send", "s1", "--text-file", "missing.md", "--json"],
        &none,
        &none,
        &[],
    );
    assert_eq!(ran.code, 2);
    assert_eq!(ran.json()["error"]["reason"], "unreadable_file");
    fs::write(none.join("bad.md"), [0x61, 0xFF]).unwrap();
    let ran = invoke(&["send", "s1", "--text-file", "bad.md"], &none, &none, &[]);
    assert_eq!(ran.code, 2);
    assert!(ran.err.contains("is not UTF-8 text"), "{}", ran.err);
    let _ = fs::remove_dir_all(&none);
}

#[test]
fn errors_say_which_refusal_and_what_to_run_next() {
    let none = fresh_dir("errors");
    let ran = invoke(&["sesions", "--json"], &none, &none, &[]);
    assert_eq!(ran.code, 2);
    let error = &ran.json()["error"];
    assert_eq!(error["reason"], "unknown_command");
    assert_eq!(
        error["nextSteps"][0]["argv"],
        json!(["momo", "agent-context", "--json"])
    );

    let ran = invoke(&["sessions", "--json"], &none, &none, &[]);
    assert_eq!(ran.code, 3);
    let error = &ran.json()["error"];
    // What callers read before stays as it was.
    assert_eq!(
        (&error["code"], &error["message"]),
        (&json!("unavailable"), &json!("Momo is not running"))
    );
    assert_eq!(error["reason"], "app_not_running");
    assert_eq!(
        error["nextSteps"][1]["argv"],
        json!(["momo", "agent-context", "--json"])
    );

    let ran = invoke(
        &["sessions", "--json"],
        &none,
        &none,
        &[("MOMO_CONTROL_OFF", "1")],
    );
    assert_eq!(ran.code, 3);
    assert_eq!(ran.json()["error"]["reason"], "control_off");

    let ran = invoke(
        &["skills", "get", "momo", "--reference", "nope", "--json"],
        &none,
        &none,
        &[],
    );
    assert_eq!(ran.code, 1);
    let error = &ran.json()["error"];
    assert_eq!(error["reason"], "unknown_reference");
    assert_eq!(
        error["nextSteps"][0]["argv"],
        json!(["momo", "skills", "get", "momo", "--references"])
    );
    let ran = invoke(&["skills", "get", "nope"], &none, &none, &[]);
    assert_eq!(ran.code, 1);
    assert!(
        ran.err.ends_with("Next step: `momo skills list`\n"),
        "{}",
        ran.err
    );
    let ran = invoke(
        &["skills", "get", "momo", "--reference", "cli"],
        &none,
        &none,
        &[],
    );
    assert_eq!(ran.code, 0);
    assert!(ran.out.starts_with("# The `momo` CLI"));
    let _ = fs::remove_dir_all(&none);
}

/// The core's answer for two devices with the same folder, one more device offline.
fn worktree_doc() -> String {
    let row = |device: &str, name: &str, branch: &str| {
        json!({
            "address": format!("{device}:/repo/app"), "device": device, "deviceName": name, "path": "/repo/app",
            "kind": "worktree", "name": "app", "repo": "repo", "branch": branch, "owner": { "kind": "agent" },
            "latest": { "session": format!("{device}s"), "title": "Fix", "state": "idle" },
            "lastActivity": "2026-12-04T00:00:00.000Z", "ageSeconds": 120,
            "sessions": [{ "session": format!("{device}s"), "state": "idle", "title": "Fix" }],
        })
    };
    json!({
        "kind": "momo.worktrees/1", "since": "7d", "total": 2, "shown": 2, "truncated": false, "partial": true,
        "devices": [
            { "id": "local", "name": "this computer", "state": "online", "listed": true },
            { "id": "d3", "name": "Air", "state": "offline", "listed": false },
        ],
        "notices": ["Air (d3) is offline: its saved sessions are not listed (partial result); its tabs open here still are."],
        "worktrees": [row("d1", "Desk", "feat"), row("d2", "Mini", "main")],
    })
    .to_string()
}

fn worktree_server() -> Fake {
    serve(Box::new(|request| {
        answered(request, tool_text(&worktree_doc()))
    }))
}

#[test]
fn worktree_ps_lists_and_show_resolves_without_opening_anything() {
    let fake = worktree_server();
    let dir = fake.dir.clone();
    let ran = invoke(&["worktree", "ps", "--since", "7d"], &dir, &dir, &[]);
    let seen = fake.finish();
    assert_eq!(ran.code, 0, "{}", ran.err);
    let lines: Vec<&str> = ran.out.lines().collect();
    assert!(lines[1].starts_with("d1:/repo/app ") && lines[2].starts_with("d2:/repo/app "));
    assert!(ran.out.contains("note: Air (d3) is offline"), "{}", ran.out);
    assert_eq!(
        seen[1]["args"],
        json!({ "scope": "worktrees", "since": "7d" })
    );

    let fake = worktree_server();
    let dir = fake.dir.clone();
    let ran = invoke(&["worktree", "ps", "--json"], &dir, &dir, &[]);
    fake.finish();
    let doc = ran.json();
    assert_eq!(doc["partial"], true);
    assert_eq!(doc["worktrees"][1]["address"], "d2:/repo/app");

    // The same folder on two computers: the path alone is ambiguous, and the refusal lists both addresses.
    let fake = worktree_server();
    let dir = fake.dir.clone();
    let ran = invoke(
        &["worktree", "show", "/repo/app", "--json"],
        &dir,
        &dir,
        &[],
    );
    fake.finish();
    assert_eq!(ran.code, 1);
    let error = &ran.json()["error"];
    assert_eq!(error["code"], "ambiguous");
    assert_eq!(error["candidates"], json!(["d1:/repo/app", "d2:/repo/app"]));
    assert_eq!(
        error["nextSteps"][0]["argv"],
        json!(["momo", "worktree", "show", "d1:/repo/app"])
    );
    assert!(
        ran.err
            .contains("Next step: `momo worktree show d2:/repo/app`")
    );

    // The exact address resolves, and nothing but the read went to Momo (no tab was focused or opened).
    let fake = worktree_server();
    let dir = fake.dir.clone();
    let ran = invoke(
        &["worktree", "show", "d2:/repo/app", "--json"],
        &dir,
        &dir,
        &[],
    );
    let seen = fake.finish();
    assert_eq!(ran.code, 0, "{}", ran.err);
    let shown = ran.json();
    assert_eq!(shown["worktree"]["deviceName"], "Mini");
    assert_eq!(shown["partial"], true);
    let methods: Vec<(&str, &str)> = seen
        .iter()
        .map(|r| {
            (
                r["method"].as_str().unwrap(),
                r["tool"].as_str().unwrap_or(""),
            )
        })
        .collect();
    assert_eq!(methods, [("hello", ""), ("tool", "momo_sessions")]);
    assert_eq!(seen[1]["args"]["scope"], "worktrees");
}
