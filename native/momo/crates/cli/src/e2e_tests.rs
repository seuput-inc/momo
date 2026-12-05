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

/// A reply line that makes the fake Momo drop the connection instead of answering.
const CLOSE: &str = "\u{0}close";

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

/// Answers one request line: `hello` with the token (unless `hello` is false: a Momo that took the connection and
/// stopped answering), the rest with `reply`.
fn answer(text: &str, reply: &Reply, hello: bool, seen: &mut Vec<Value>) -> Vec<Value> {
    let request: Value = serde_json::from_str(text).unwrap();
    seen.push(request.clone());
    if request["method"] == "hello" {
        if !hello {
            return Vec::new();
        }
        return vec![json!({ "id": request["id"], "ok": true, "result": {} })];
    }
    reply(&request)
}

fn serve(reply: Reply) -> Fake {
    serve_with(reply, true)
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
fn serve_with(reply: Reply, hello: bool) -> Fake {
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
            for line in answer(&text, &reply, hello, &mut seen) {
                if line == CLOSE {
                    return seen;
                }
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
fn serve_with(reply: Reply, hello: bool) -> Fake {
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
                for line in answer(&text, &reply, hello, &mut seen) {
                    if line == CLOSE {
                        return seen;
                    }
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
    invoke_with(argv, dir, cwd, env, "줄 하나\r\n둘\r\n".as_bytes())
}

fn invoke_with(argv: &[&str], dir: &Path, cwd: &Path, env: &[(&str, &str)], input: &[u8]) -> Ran {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let mut stdin: &[u8] = input;
    let mut vars: HashMap<String, String> = env
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    vars.insert("MOMO_CONTROL_DIR".into(), dir.display().to_string());
    let home = vars
        .get("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| dir.to_owned());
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
            home,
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

/// Each form `agent-context` lists for a checks command is what its parser takes: its flags and positionals parse
/// to that form, too few positionals or an unlisted flag are refused.
fn local_forms_parse_as_listed(command: &Value) {
    let name = command["name"].as_str().unwrap();
    for form in command["forms"].as_array().unwrap() {
        let path: Vec<String> = form["path"]
            .as_array()
            .unwrap()
            .iter()
            .skip(1)
            .map(|word| word.as_str().unwrap().to_owned())
            .collect();
        let flags: Vec<String> = form["flags"]
            .as_array()
            .unwrap()
            .iter()
            .map(|flag| flag.as_str().unwrap().to_owned())
            .collect();
        let words: Vec<String> = form["positionals"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|p| p["required"] == true)
            .map(|p| {
                p["name"]
                    .as_str()
                    .unwrap()
                    .split('|')
                    .next()
                    .unwrap()
                    .to_owned()
            })
            .collect();
        let argv = [path.clone(), flags.clone(), words.clone()].concat();
        let parsed = momo_checks::cli::parse_local(name, &argv)
            .unwrap()
            .unwrap_or_else(|e| panic!("{name} {argv:?}: {e}"));
        assert_eq!(
            Some(parsed.form.action),
            path.first().map(String::as_str).or(Some(""))
        );
        for flag in &flags {
            assert!(parsed.has(flag.trim_start_matches("--")), "{name} {flag}");
        }
        assert_eq!(parsed.positionals, words, "{name} {path:?}");
        assert_eq!(form["minPositionals"], words.len());
        if !words.is_empty() {
            assert!(momo_checks::cli::parse_local(name, &path).unwrap().is_err());
        }
        let unlisted = [path, vec!["--unlisted".to_owned()], words].concat();
        assert!(
            momo_checks::cli::parse_local(name, &unlisted)
                .unwrap()
                .is_err(),
            "{name}"
        );
    }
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
            (None, Some(local)) => local.flags().iter().map(|f| (*f).to_owned()).collect(),
            _ => panic!("agent-context lists {name}, which nothing parses"),
        };
        assert_eq!(listed, parsed, "{name}");
        if local_spec(name).is_some() {
            local_forms_parse_as_listed(command);
        }
    }
    let checks = commands.iter().find(|c| c["name"] == "checks").unwrap();
    assert_eq!(checks["forms"][0]["path"], json!(["checks", "wait"]));
    assert!(
        checks["exitCodes"]["4"]
            .as_str()
            .unwrap()
            .starts_with("unknown")
    );
    assert_eq!(checks["globalFlags"], json!([]));
    let check = commands.iter().find(|c| c["name"] == "check").unwrap();
    assert_eq!(check["forms"][0]["path"], json!(["check"]));
    assert_eq!(check["forms"][0]["positionals"][0]["name"], "CMD");
    assert_eq!(check["forms"][0]["commandTail"], true);
    assert!(check["exitCodes"]["130"].is_string() && check["exitCodes"]["4"].is_string());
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
        text.out.contains("[offline] momo skills [list|get]"),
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
    assert_eq!(ran.json()["error"]["reason"], "unreadable_input");
    fs::write(none.join("bad.md"), [0x61, 0xFF]).unwrap();
    let ran = invoke(&["send", "s1", "--text-file", "bad.md"], &none, &none, &[]);
    assert_eq!(ran.code, 2);
    assert!(ran.err.contains("is not UTF-8 text"), "{}", ran.err);
    let _ = fs::remove_dir_all(&none);
}

/// Each refusal is the CLI's own (exit 2, `usage`), made before any socket: the folder has no Momo, so reaching for
/// one would have answered exit 3 instead.
fn refused_here(ran: &Ran, reason: &str) {
    assert_eq!(ran.code, 2, "{}{}", ran.out, ran.err);
    let error = &ran.json()["error"];
    assert_eq!(error["code"], "usage", "{error}");
    assert_eq!(error["reason"], reason, "{error}");
    assert!(error["message"].as_str().is_some_and(|m| !m.is_empty()));
    assert!(!error["nextSteps"].as_array().unwrap().is_empty());
}

#[test]
fn an_input_too_large_cut_or_empty_is_refused_before_any_socket() {
    let none = fresh_dir("inputs");
    fs::write(
        none.join("big.md"),
        vec![b'a'; crate::input::MAX_INPUT_BYTES + 1],
    )
    .unwrap();
    fs::write(none.join("cut.md"), [0xFF, 0xFE, 0x61, 0x00, 0x62]).unwrap();
    fs::write(none.join("blank.md"), "\r\n\n  \n").unwrap();
    for (file, reason) in [
        ("big.md", "input_too_large"),
        ("cut.md", "not_text"),
        ("blank.md", "empty_input"),
    ] {
        let ran = invoke(
            &["send", "s1", "--text-file", file, "--json"],
            &none,
            &none,
            &[],
        );
        refused_here(&ran, reason);
    }
    // The same through stdin: an endless or oversized pipe, a cut UTF-16 text, nothing but line ends.
    let big = vec![b'x'; crate::input::MAX_INPUT_BYTES + 1];
    for (input, reason) in [
        (&big[..], "input_too_large"),
        (&[0xFF, 0xFE, 0x61, 0x00, 0x62][..], "not_text"),
        (&b"\r\n\r\n"[..], "empty_input"),
    ] {
        let ran = invoke_with(&["send", "s1", "-", "--json"], &none, &none, &[], input);
        refused_here(&ran, reason);
    }
    let ran = invoke_with(
        &["item", "comment", "3", "--text-file", "-", "--json"],
        &none,
        &none,
        &[],
        b"  \n",
    );
    refused_here(&ran, "empty_input");
    let _ = fs::remove_dir_all(&none);
}

#[test]
fn every_refusal_with_json_is_one_envelope() {
    // Momo's own refusal: its code and message as they were, with the reason and the steps to take.
    let fake = serve(Box::new(|request| {
        vec![json!({ "id": request["id"], "ok": false,
                     "error": { "code": "agent_blocked", "message": "waits on the person" } })]
    }));
    let dir = fake.dir.clone();
    let ran = invoke(&["send", "s1", "hi", "--json"], &dir, &dir, &[]);
    fake.finish();
    assert_eq!(ran.code, 1);
    let error = &ran.json()["error"];
    assert_eq!(error["code"], "agent_blocked");
    assert_eq!(error["message"], "waits on the person");
    assert_eq!(error["reason"], "agent_blocked");
    assert_eq!(
        error["nextSteps"][1]["argv"],
        json!(["momo", "state", "s1"])
    );

    // A tool that refuses (an unknown device): the same envelope, the tool's text and isError kept beside it.
    let fake = serve(Box::new(|request| {
        answered(
            request,
            json!({ "text": "No paired device named UNKNOWN.", "isError": true }),
        )
    }));
    let dir = fake.dir.clone();
    let ran = invoke(
        &["worktree", "ps", "--device", "UNKNOWN", "--json"],
        &dir,
        &dir,
        &[],
    );
    fake.finish();
    assert_eq!(ran.code, 1);
    let shown = ran.json();
    assert_eq!(shown["ok"], false);
    assert_eq!(shown["error"]["code"], "tool_error");
    assert_eq!(shown["error"]["message"], "No paired device named UNKNOWN.");
    assert_eq!(shown["error"]["reason"], "tool_refused");
    assert!(!shown["error"]["nextSteps"].as_array().unwrap().is_empty());
    assert_eq!(
        (&shown["text"], &shown["isError"]),
        (&json!("No paired device named UNKNOWN."), &json!(true))
    );

    // Stdin that is not JSON where JSON goes: refused here, in the same shape.
    let none = fresh_dir("badjson");
    let ran = invoke_with(
        &["call", "momo_sessions", "-", "--json"],
        &none,
        &none,
        &[],
        b"{nope",
    );
    refused_here(&ran, "bad_stdin_json");
    assert_eq!(ran.json()["error"]["message"], "stdin is not valid JSON");
    let _ = fs::remove_dir_all(&none);
}

#[test]
fn agent_context_answers_from_the_schema_when_momo_stops_answering() {
    // A Momo that takes the connection and never writes a byte, not even to the hello.
    let fake = serve_with(Box::new(|_| Vec::new()), false);
    let dir = fake.dir.clone();
    let started = std::time::Instant::now();
    let ran = invoke(&["agent-context", "--json"], &dir, &dir, &[]);
    let took = started.elapsed();
    // Its thread stays blocked on that connection; the test leaves it, as the process would.
    drop(fake);
    assert_eq!(ran.code, 0, "{}", ran.err);
    assert!(
        took < crate::run::APP_PROBE_DEADLINE + std::time::Duration::from_secs(3),
        "{took:?}"
    );
    let doc = ran.json();
    assert_eq!(doc["appConnected"], false);
    assert_eq!(doc["appReason"], "app_not_responding");
    assert_eq!(
        doc["commands"].as_array().unwrap().len(),
        SPECS.len() + momo_checks::cli::LOCAL_SPECS.len()
    );
    let _ = fs::remove_dir_all(&dir);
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

/// The core's answer for two devices with the same folder, one more device offline. With `select` it keeps the rows
/// the core would: the exact address alone, else every row with that path or name (the core's `selects`).
fn worktree_doc(select: Option<&str>) -> String {
    let row = |device: &str, name: &str, branch: &str| {
        json!({
            "address": format!("{device}:/repo/app"), "device": device, "deviceName": name, "path": "/repo/app",
            "kind": "worktree", "name": "app", "repo": "repo", "branch": branch, "owner": { "kind": "agent" },
            "latest": { "session": format!("{device}s"), "title": "Fix", "state": "idle" },
            "lastActivity": "2026-12-04T00:00:00.000Z", "ageSeconds": 120,
            "sessions": [{ "session": format!("{device}s"), "state": "idle", "title": "Fix" }],
        })
    };
    let mut rows = vec![row("d1", "Desk", "feat"), row("d2", "Mini", "main")];
    if let Some(select) = select {
        let exact: Vec<Value> = rows
            .iter()
            .filter(|row| row["address"] == select)
            .cloned()
            .collect();
        rows = if exact.is_empty() {
            rows.into_iter()
                .filter(|row| row["path"] == select || row["name"] == select)
                .collect()
        } else {
            exact
        };
    }
    json!({
        "kind": "momo.worktrees/1", "since": "7d", "total": rows.len(), "shown": rows.len(), "truncated": false,
        "partial": true,
        "devices": [
            { "id": "local", "name": "this computer", "state": "online", "listed": true },
            { "id": "d3", "name": "Air", "state": "offline", "listed": false },
        ],
        "notices": ["Air (d3) is offline: its checkouts are not listed (partial result)."],
        "worktrees": rows,
    })
    .to_string()
}

fn worktree_server() -> Fake {
    serve(Box::new(|request| {
        answered(
            request,
            tool_text(&worktree_doc(request["args"]["select"].as_str())),
        )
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

    // The exact address resolves: the core matched it (`select`), and nothing but that read went to Momo.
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
    assert_eq!(
        shown["notices"][0],
        "Air (d3) is offline: its checkouts are not listed (partial result)."
    );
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
    assert_eq!(seen[1]["args"]["select"], "d2:/repo/app");

    // The text form says the listing is partial too.
    let fake = worktree_server();
    let dir = fake.dir.clone();
    let ran = invoke(&["worktree", "show", "d2:/repo/app"], &dir, &dir, &[]);
    fake.finish();
    assert_eq!(ran.code, 0, "{}", ran.err);
    assert!(ran.out.starts_with("d2:/repo/app\n"), "{}", ran.out);
    assert!(
        ran.out
            .contains("note: Air (d3) is offline: its checkouts are not listed (partial result)."),
        "{}",
        ran.out
    );
}

fn refused(request: &Value, code: &str, message: &str) -> Vec<Value> {
    vec![json!({ "id": request["id"], "ok": false, "error": { "code": code, "message": message } })]
}

#[test]
fn request_ids_ride_on_open_and_send_and_refusals_point_to_request_show() {
    let fake = serve(Box::new(|request| {
        answered(
            request,
            json!({
                "text": "Opened session s1 in tab s1.",
                "isError": false,
                "replayed": true,
                "requestId": "r1",
            }),
        )
    }));
    let dir = fake.dir.clone();
    let ran = invoke(&["open", "go", "--retry-request", "r1"], &dir, &dir, &[]);
    let seen = fake.finish();
    assert_eq!(ran.code, 0, "{}", ran.err);
    // The receipt exactly as it first was; that nothing ran again goes beside it.
    assert_eq!(ran.out, "Opened session s1 in tab s1.\n");
    assert!(
        ran.err
            .contains("request r1 was already done; nothing ran again"),
        "{}",
        ran.err
    );
    assert_eq!(seen[1]["method"], "tool");
    assert_eq!(seen[1]["tool"], "momo_session_open");
    assert_eq!(seen[1]["requestId"], "r1");
    assert_eq!(seen[1]["args"], json!({ "message": "go" }));

    // A different message under the same id: a conflict, and the way to see what the id already did, as this
    // caller (ids are per --caller name).
    let fake = serve(Box::new(|request| {
        refused(
            request,
            "request_conflict",
            "Request r2 already sent a different message",
        )
    }));
    let dir = fake.dir.clone();
    let ran = invoke(
        &[
            "send",
            "s1",
            "other",
            "--request-id",
            "r2",
            "--caller",
            "bot",
            "--json",
        ],
        &dir,
        &dir,
        &[],
    );
    let seen = fake.finish();
    assert_eq!(ran.code, 1);
    assert_eq!(seen[0]["caller"], "bot");
    assert_eq!(seen[1]["requestId"], "r2");
    let error = &ran.json()["error"];
    assert_eq!(error["code"], "request_conflict");
    assert_eq!(error["reason"], "request_conflict");
    assert_eq!(
        error["nextSteps"][0]["argv"],
        json!(["momo", "request", "show", "r2", "--caller", "bot", "--json"])
    );

    // An id given empty names no request: refused before any socket, for both spellings and both commands.
    let none = fresh_dir("request-empty");
    for argv in [
        &["send", "s1", "hi", "--request-id", ""][..],
        &["send", "s1", "hi", "--retry-request", "  "],
        &["open", "go", "--request-id", ""],
        &["open", "go", "--retry-request", " "],
    ] {
        let ran = invoke(argv, &none, &none, &[]);
        assert_eq!(ran.code, 2, "{argv:?}: {}", ran.err);
        assert!(ran.err.contains("must not be empty"), "{}", ran.err);
    }

    // One id flag at a time, refused before any socket.
    let none = fresh_dir("request-flags");
    let ran = invoke(
        &[
            "send",
            "s1",
            "hi",
            "--request-id",
            "a",
            "--retry-request",
            "b",
        ],
        &none,
        &none,
        &[],
    );
    assert_eq!(ran.code, 2, "{}", ran.err);
}

#[test]
fn request_show_tells_completed_expired_and_unknown_apart() {
    let fake = serve(Box::new(|request| {
        answered(
            request,
            json!({
                "requestId": "r1",
                "state": "completed",
                "action": "send",
                "receipt": "Sent to s1.",
                "nextSteps": [{ "argv": ["momo", "state", "s1"], "why": "Where it is now." }],
            }),
        )
    }));
    let dir = fake.dir.clone();
    let ran = invoke(&["request", "show", "r1"], &dir, &dir, &[]);
    let seen = fake.finish();
    assert_eq!(ran.code, 0, "{}", ran.err);
    assert_eq!(
        seen[1],
        json!({ "id": seen[1]["id"], "method": "request", "action": "show", "requestId": "r1" })
    );
    assert!(
        ran.out
            .starts_with("request r1: completed (send)\nSent to s1.\nnext: momo state s1"),
        "{}",
        ran.out
    );

    for (code, reason) in [
        ("request_unknown", "request_unknown"),
        ("request_expired", "request_expired"),
    ] {
        let fake = serve(Box::new(move |request| {
            refused(request, code, "no such request")
        }));
        let dir = fake.dir.clone();
        let ran = invoke(&["request", "show", "r9", "--json"], &dir, &dir, &[]);
        fake.finish();
        assert_eq!(ran.code, 1);
        assert_eq!(ran.json()["error"]["reason"], reason);
    }

    let none = fresh_dir("request-show");
    let ran = invoke(&["request", "show"], &none, &none, &[]);
    assert_eq!(ran.code, 2);
    assert!(ran.err.contains("request show needs ID"), "{}", ran.err);
}

#[test]
fn read_cursor_reads_forward_and_never_goes_with_before() {
    let page = json!({
        "session": "s1",
        "source": "live",
        "items": [{ "index": 4, "role": "assistant", "text": "assistant: done" }],
        "nextCursor": "l5.abcdef01",
        "truncated": false,
        "rolledOver": false,
        "state": "idle",
        "stopReason": "stop",
        "exitReason": null,
        "disconnected": false,
        "released": false,
    });
    let doc = page.clone();
    let fake = serve(Box::new(move |request| {
        answered(request, tool_text(&doc.to_string()))
    }));
    let dir = fake.dir.clone();
    let ran = invoke(
        &["read", "s1", "--cursor", "l4.abcdef01", "--json"],
        &dir,
        &dir,
        &[],
    );
    let seen = fake.finish();
    assert_eq!(ran.code, 0, "{}", ran.err);
    assert_eq!(
        seen[1]["args"],
        json!({ "session": "s1", "after": "l4.abcdef01" })
    );
    assert_eq!(ran.json(), page);

    let doc = page.clone();
    let fake = serve(Box::new(move |request| {
        answered(request, tool_text(&doc.to_string()))
    }));
    let dir = fake.dir.clone();
    let ran = invoke(&["read", "s1", "--after", "0"], &dir, &dir, &[]);
    fake.finish();
    assert_eq!(
        ran.out,
        "[4] assistant: done\n[state idle, stopped: stop · next: --cursor l5.abcdef01]\n"
    );

    let none = fresh_dir("read-cursor");
    for argv in [
        &["read", "s1", "--cursor", "0", "--before", "3"][..],
        &["read", "s1", "--cursor", "0", "--after", "0"][..],
    ] {
        assert_eq!(invoke(argv, &none, &none, &[]).code, 2, "{argv:?}");
    }
}

#[test]
fn terminal_commands_read_only_and_tell_exit_timeout_and_disconnect_apart() {
    let fake = serve(Box::new(|request| {
        answered(
            request,
            json!({ "terminals": [{
                "id": "pty1", "session": "s1", "sessionTitle": "Alpha", "name": null, "shell": "zsh",
                "status": "running", "exitCode": null, "error": null, "cursor": 12,
            }] }),
        )
    }));
    let dir = fake.dir.clone();
    let ran = invoke(&["terminal", "list", "--session", "s1"], &dir, &dir, &[]);
    let seen = fake.finish();
    assert_eq!(ran.code, 0, "{}", ran.err);
    assert_eq!(
        seen[1],
        json!({ "id": seen[1]["id"], "method": "terminal", "action": "list", "session": "s1" })
    );
    assert_eq!(
        ran.out,
        "pty1\trunning\tzsh\tsession s1 \"Alpha\"\tcursor 12\n"
    );

    let fake = serve(Box::new(|request| {
        answered(
            request,
            json!({ "id": "pty1", "status": "running", "lines": ["a", "b"], "nextCursor": 16,
                    "truncated": false, "rolledOver": true, "source": "terminal" }),
        )
    }));
    let dir = fake.dir.clone();
    let ran = invoke(
        &["terminal", "read", "pty1", "--cursor", "2", "--lines", "10"],
        &dir,
        &dir,
        &[],
    );
    let seen = fake.finish();
    assert_eq!(ran.code, 0, "{}", ran.err);
    assert_eq!(seen[1]["cursor"], 2);
    assert_eq!(seen[1]["lines"], 10);
    assert!(seen[1].get("incarnation").is_none());
    assert_eq!(
        ran.out,
        "(output before this was dropped from the scrollback)\na\nb\n[running · next: --cursor 16]\n"
    );

    // An exit, a timeout and a dropped connection are three answers.
    let fake = serve(Box::new(|request| {
        answered(
            request,
            json!({ "id": "pty1", "status": "exited", "exitCode": 0, "matched": "exit" }),
        )
    }));
    let dir = fake.dir.clone();
    let ran = invoke(
        &[
            "terminal",
            "wait",
            "pty1",
            "--for",
            "exit",
            "--timeout",
            "5",
        ],
        &dir,
        &dir,
        &[],
    );
    let seen = fake.finish();
    assert_eq!(ran.code, 0, "{}", ran.err);
    assert_eq!(seen[1]["timeoutMs"], 5000);
    assert_eq!(seen[1]["for"], "exit");
    assert_eq!(ran.out, "terminal pty1 exited 0\n");

    let fake = serve(Box::new(|request| {
        refused(request, "timeout", "still running (this is no exit)")
    }));
    let dir = fake.dir.clone();
    let ran = invoke(
        &["terminal", "wait", "pty1", "--timeout", "1", "--json"],
        &dir,
        &dir,
        &[],
    );
    fake.finish();
    assert_eq!(ran.code, 1);
    assert_eq!(ran.json()["error"]["reason"], "timeout");

    let fake = serve(Box::new(|_| vec![json!(CLOSE)]));
    let dir = fake.dir.clone();
    let ran = invoke(&["terminal", "wait", "pty1", "--json"], &dir, &dir, &[]);
    fake.finish();
    assert_eq!(ran.code, 1);
    let error = &ran.json()["error"];
    assert_eq!(error["code"], "unavailable");
    assert_eq!(error["reason"], "disconnected");
    assert!(
        error["nextSteps"][0]["why"]
            .as_str()
            .unwrap()
            .contains("no exit, no timeout"),
        "{error}"
    );

    let fake = serve(Box::new(|request| {
        refused(
            request,
            "device_unsupported",
            "Only this computer's terminals can be read",
        )
    }));
    let dir = fake.dir.clone();
    let ran = invoke(
        &["terminal", "list", "--device", "d2", "--json"],
        &dir,
        &dir,
        &[],
    );
    let seen = fake.finish();
    assert_eq!(seen[1]["device"], "d2");
    assert_eq!(ran.json()["error"]["reason"], "device_unsupported");

    // Nothing but list, read and wait: writing to, starting or closing a terminal is no CLI command.
    let none = fresh_dir("terminal");
    for action in ["write", "send", "create", "close"] {
        let ran = invoke(&["terminal", action, "pty1"], &none, &none, &[]);
        assert_eq!(ran.code, 2, "{action}");
    }
    assert_eq!(invoke(&["terminal", "read"], &none, &none, &[]).code, 2);
    assert_eq!(
        invoke(
            &["terminal", "wait", "pty1", "--for", "idle"],
            &none,
            &none,
            &[]
        )
        .code,
        2
    );
}

#[test]
fn terminal_reads_and_waits_keep_to_one_run_and_tell_a_restart_and_a_failed_launch() {
    let fake = serve(Box::new(|request| {
        refused(
            request,
            "terminal_restarted",
            "Terminal pty1 restarted its shell (incarnation a is now b)",
        )
    }));
    let dir = fake.dir.clone();
    let ran = invoke(
        &["terminal", "read", "pty1", "--incarnation", "a", "--json"],
        &dir,
        &dir,
        &[],
    );
    let seen = fake.finish();
    assert_eq!(ran.code, 1);
    assert_eq!(seen[1]["incarnation"], "a");
    let error = &ran.json()["error"];
    assert_eq!(error["reason"], "terminal_restarted");
    assert_eq!(
        error["nextSteps"][1]["argv"],
        json!(["momo", "terminal", "list", "--json"])
    );

    let fake = serve(Box::new(|request| {
        refused(
            request,
            "terminal_failed",
            "Terminal pty1 never started its shell, so it has no exit: spawn ENOENT",
        )
    }));
    let dir = fake.dir.clone();
    let ran = invoke(
        &[
            "terminal",
            "wait",
            "pty1",
            "--incarnation",
            "a",
            "--for",
            "exit",
            "--json",
        ],
        &dir,
        &dir,
        &[],
    );
    let seen = fake.finish();
    assert_eq!(ran.code, 1);
    assert_eq!(seen[1]["incarnation"], "a");
    assert_eq!(ran.json()["error"]["reason"], "terminal_failed");

    for code in ["control_off", "request_journal_unavailable"] {
        let fake = serve(Box::new(move |request| refused(request, code, "refused")));
        let dir = fake.dir.clone();
        let ran = invoke(&["terminal", "list", "--json"], &dir, &dir, &[]);
        fake.finish();
        assert_eq!(ran.code, 1);
        let error = &ran.json()["error"];
        assert_eq!(error["reason"], code);
        assert!(error["nextSteps"][0]["why"].is_string(), "{error}");
    }

    // --incarnation goes with read and wait only.
    let none = fresh_dir("terminal-incarnation");
    let ran = invoke(
        &["terminal", "list", "--incarnation", "a"],
        &none,
        &none,
        &[],
    );
    assert_eq!(ran.code, 2, "{}", ran.err);
}

#[test]
fn isolated_home_uses_app_locator_and_embedded_skills() {
    let root = fresh_dir("isolated");
    let home = root.join("accounts/antigravity/acc-1");
    fs::create_dir_all(&home).unwrap();
    let env = [("HOME", home.to_str().unwrap())];
    // A session Momo runs for a paired computer or the phone page gets the same locator as this computer's own
    // (item 216): a leftover `MOMO_CONTROL_OFF=1` from an older Momo changes nothing.
    let hosted = [env[0], ("MOMO_CONTROL_OFF", "1")];
    assert_eq!(
        crate::endpoint::control_dir(&HashMap::new(), "darwin", &home),
        root.join("control")
    );
    for (argv, action) in [
        (vec!["app", "sidebar.projects"], "sidebar.projects"),
        (
            vec!["repo", "list", "--on", "맥미니", "--json"],
            "sidebar.projects",
        ),
        (vec!["device", "list"], "remote.devices"),
    ] {
        let fake = serve(Box::new(move |req| {
            assert_eq!(req["args"]["action"], action);
            if req["args"]["args"]["rows"] == true {
                assert_eq!(req["args"]["args"]["device"], "맥미니");
            }
            answered(
                req,
                tool_text(if action == "remote.devices" {
                    "host dev: 맥미니 (online)"
                } else {
                    r#"[{"id":"/sample","name":"sample","path":"/sample"}]"#
                }),
            )
        }));
        let ran = invoke(&argv, &fake.dir, &home, &hosted);
        fake.finish();
        assert_eq!(ran.code, 0, "{}", ran.err);
        assert!(ran.out.contains(if action == "remote.devices" {
            "online"
        } else {
            "sample"
        }));
    }
    assert_eq!(invoke(&["skills"], &root, &home, &env).code, 0);
    assert_eq!(
        invoke(&["skills", "get", "momo"], &root, &home, &env).code,
        0
    );
    let control = root.join("control");
    fs::create_dir(&control).unwrap();
    fs::write(
        root.join("prefs.json"),
        r#"{"sidebarProjects":{"projects":[{"path":"/sample"}]}}"#,
    )
    .unwrap();
    fs::create_dir(root.join("items.sqlite3")).unwrap(); // No database is usable.
    let saved = invoke(&["repo", "list", "--json"], &control, &home, &env);
    assert_eq!(saved.code, 0);
    assert_eq!(saved.json()[0]["id"], "/sample");
    assert_ne!(
        invoke(&["repo", "list", "--on", "away"], &control, &home, &env).code,
        0
    );
    let saved = invoke(&["repo", "list", "--json"], &control, &home, &hosted);
    assert_eq!(saved.code, 0, "{}", saved.err);
    assert_eq!(saved.json()[0]["id"], "/sample");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn hosted_mcp_lists_tools_and_opens_item_one_over_its_leased_socket() {
    let fake = serve(Box::new(|request| match request["method"].as_str() {
        Some("hostTools") => answered(
            request,
            json!([{"name":"momo_session_open","description":"Open a worker","inputSchema":{"type":"object"}}]),
        ),
        Some("tool") => answered(request, tool_text("Item #1 generation 1 held.")),
        method => panic!("unexpected {method:?}"),
    }));
    let input = [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"momo_session_open","arguments":{"item":"#1","message":"work"}}}),
    ].map(|f| f.to_string()).join("\n");
    let ran = invoke_with(
        &["mcp"],
        &fake.dir,
        &fake.dir,
        &[("MOMO_SESSION_LEASE", "test-proof")],
        input.as_bytes(),
    );
    assert_eq!(ran.code, 0, "{}", ran.err);
    let replies: Vec<Value> = ran
        .out
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(replies.len(), 3);
    assert_eq!(replies[0]["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(
        replies[1]["result"]["tools"][0]["name"],
        "momo_session_open"
    );
    assert_eq!(
        replies[2]["result"]["content"][0]["text"],
        "Item #1 generation 1 held."
    );
    let requests = fake.finish();
    assert_eq!(requests[0]["sessionLease"], "test-proof");
    assert_eq!(requests[2]["args"]["item"], "#1");
}
