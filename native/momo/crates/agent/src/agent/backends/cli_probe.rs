//! Probes of the installed `claude` and `codex` CLIs: a bot's instructions, multi-line, quoted and in Korean, go through
//! the same command builders and spawn (`build_tokio_command`, a Windows `.cmd` shim through cmd.exe included) as a
//! chat's turn, to a loopback endpoint that records each request and refuses it, so no model is called and no account
//! is used (a temp home, a fake key). Ignored by default; run one with the CLI's path:
//! `MOMO_PROBE_CLAUDE=%APPDATA%\npm\claude.cmd cargo test -p momo-core cli_probe -- --ignored`
//! (`MOMO_PROBE_CODEX` for Codex).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::claude_cli::{InstructionsFile, build_claude_command, claude_instructions};
use super::codex_cli::{InstructionsProfile, build_codex_exec_command};
use super::detect::build_tokio_command;
use crate::agent::types::{SessionSpec, TurnInput};

/// A bot's instructions as long as a real one runs and longer than any command line carries (cmd.exe's 8,191
/// characters, CreateProcess's 32,767 bytes as UTF-16): 20,000 characters on many lines, quoted, in Korean, with what
/// cmd.exe reads (`% ! ^ & | < > ( )`, `%PATH%`).
fn rules() -> String {
    let mut text = String::from("<momo-bot>\n");
    let mut line = 0;
    while text.chars().count() < 20_000 - "</momo-bot>".len() {
        line += 1;
        text.push_str(&format!(
            "{line:05} 봇의 규칙 줄 \"인용\" \\ back\\slash 100% & | < > ^ ( ) !bang! %PATH% 끝\n"
        ));
    }
    let keep = 20_000 - "</momo-bot>".len();
    let mut text: String = text.chars().take(keep).collect();
    text.push_str("</momo-bot>");
    assert_eq!(text.chars().count(), 20_000);
    text
}

/// A loopback HTTP endpoint: every request body is kept, every answer is a 400.
async fn loopback() -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let kept = Arc::clone(&bodies);
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let kept = Arc::clone(&kept);
            tokio::spawn(async move {
                let mut data = Vec::new();
                let mut chunk = [0u8; 65536];
                loop {
                    let Ok(read) = socket.read(&mut chunk).await else {
                        return;
                    };
                    if read == 0 {
                        return;
                    }
                    data.extend_from_slice(&chunk[..read]);
                    let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") else {
                        continue;
                    };
                    let head = String::from_utf8_lossy(&data[..end]).to_ascii_lowercase();
                    let length = head
                        .lines()
                        .find_map(|line| line.strip_prefix("content-length:"))
                        .and_then(|value| value.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    if data.len() >= end + 4 + length {
                        let body = String::from_utf8_lossy(&data[end + 4..end + 4 + length]);
                        kept.lock().unwrap().push(body.into_owned());
                        break;
                    }
                }
                let answer = r#"{"type":"error","error":{"type":"invalid_request_error","message":"loopback probe"}}"#;
                let reply = format!(
                    "HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}",
                    answer.len()
                );
                let _ = socket.write_all(reply.as_bytes()).await;
            });
        }
    });
    (url, bodies)
}

async fn run(spec: &super::detect::CliCommandSpec, home: &Path, env: BTreeMap<String, String>) {
    let mut cmd = build_tokio_command(spec, Some(home), &env, &[]);
    let mut child = cmd.spawn().expect("the CLI starts");
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(b"hello\n").await.unwrap();
    drop(stdin);
    let output = tokio::time::timeout(Duration::from_secs(120), child.wait_with_output())
        .await
        .expect("the CLI ends within two minutes")
        .unwrap();
    let tail = |bytes: &[u8]| {
        let text = String::from_utf8_lossy(bytes).into_owned();
        text.chars()
            .rev()
            .take(600)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<String>()
    };
    eprintln!(
        "exit {:?} stdout: {} stderr: {}",
        output.status,
        tail(&output.stdout),
        tail(&output.stderr)
    );
}

fn probe_home(name: &str) -> PathBuf {
    let home = crate::fs::disk::make_temp_dir(name).unwrap();
    std::fs::create_dir_all(home.join(".config")).unwrap();
    home
}

fn home_env(home: &Path) -> BTreeMap<String, String> {
    let home = home.to_string_lossy().into_owned();
    BTreeMap::from([
        ("HOME".to_owned(), home.clone()),
        ("USERPROFILE".to_owned(), home),
    ])
}

#[tokio::test]
#[ignore = "runs the installed claude CLI; set MOMO_PROBE_CLAUDE"]
async fn claude_rules_arrive_intact_through_the_installed_cli() {
    let binary = PathBuf::from(std::env::var("MOMO_PROBE_CLAUDE").expect("MOMO_PROBE_CLAUDE"));
    let (url, bodies) = loopback().await;
    let home = probe_home("momo-claude-probe-");
    let mut spec = SessionSpec::new("probe", &home);
    spec.extra_args = vec!["--bare".to_owned()];
    let mut turn = TurnInput::text("hello");
    let rules = rules();
    turn.system_prompt = Some(rules.clone());
    let file = InstructionsFile::write(claude_instructions(&spec, Some(&turn)).unwrap()).unwrap();
    let command = build_claude_command(
        binary,
        &spec,
        Some(&turn),
        None,
        cfg!(windows),
        Some(file.path()),
        None,
    );
    eprintln!("cmd shim: {}", command.use_cmd_shim);
    let mut env = home_env(&home);
    env.insert(
        "CLAUDE_CONFIG_DIR".into(),
        home.join(".claude").to_string_lossy().into_owned(),
    );
    env.insert("ANTHROPIC_BASE_URL".into(), url);
    env.insert("ANTHROPIC_API_KEY".into(), "sk-ant-loopback".into());
    env.insert("CLAUDE_CODE_MAX_RETRIES".into(), "0".into());
    env.insert(
        "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC".into(),
        "1".into(),
    );
    run(&command, &home, env).await;
    let bodies = bodies.lock().unwrap().clone();
    let request: Value = bodies
        .iter()
        .filter_map(|body| serde_json::from_str::<Value>(body).ok())
        .find(|body| body.get("system").is_some())
        .expect("a messages request");
    let system: String = request["system"]
        .as_array()
        .map(|blocks| {
            blocks
                .iter()
                .filter_map(|b| b["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_else(|| request["system"].as_str().unwrap_or_default().to_owned());
    assert!(
        system.contains(&rules),
        "system prompt holds the 20,000 characters intact"
    );
    let said = request["messages"].to_string();
    assert!(!said.contains("momo-bot"), "the user's message: {said}");
    assert!(said.contains("hello"), "the user's message: {said}");
    drop(file);
    let _ = std::fs::remove_dir_all(home);
}

#[tokio::test]
#[ignore = "runs the installed codex CLI; set MOMO_PROBE_CODEX"]
async fn codex_rules_arrive_intact_through_the_installed_cli() {
    let binary = PathBuf::from(std::env::var("MOMO_PROBE_CODEX").expect("MOMO_PROBE_CODEX"));
    let (url, bodies) = loopback().await;
    let home = probe_home("momo-codex-probe-");
    let mut spec = SessionSpec::new("probe", &home);
    // Not Ask: Ask runs over `app-server`, never `codex exec`.
    spec.approval_mode = crate::agent::types::ApprovalMode::ReadOnly;
    spec.extra_args = [
        "model_provider=\"loop\"".to_owned(),
        "model_providers.loop.name=\"loop\"".to_owned(),
        format!("model_providers.loop.base_url=\"{url}/v1\""),
        "model_providers.loop.wire_api=\"responses\"".to_owned(),
        "model_providers.loop.request_max_retries=0".to_owned(),
        "model_providers.loop.stream_max_retries=0".to_owned(),
    ]
    .into_iter()
    .flat_map(|pair| ["-c".to_owned(), pair])
    .chain(["--skip-git-repo-check".to_owned()])
    .collect();
    let mut turn = TurnInput::text("hello");
    let rules = rules();
    turn.system_prompt = Some(rules.clone());
    let profile = InstructionsProfile::write(&home, &rules).unwrap();
    let command =
        build_codex_exec_command(binary, &spec, &turn, None, cfg!(windows), Some(&profile))
            .expect("ReadOnly runs on codex exec");
    eprintln!("cmd shim: {}", command.use_cmd_shim);
    let mut env = home_env(&home);
    env.insert("CODEX_HOME".into(), home.to_string_lossy().into_owned());
    run(&command, &home, env).await;
    let bodies = bodies.lock().unwrap().clone();
    let request: Value = bodies
        .iter()
        .filter_map(|body| serde_json::from_str::<Value>(body).ok())
        .find(|body| body.get("input").is_some())
        .expect("a responses request");
    let said = |role: &str| -> Vec<String> {
        request["input"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|item| item["role"] == role)
            .map(|item| {
                item["content"]
                    .as_array()
                    .map(|parts| {
                        parts
                            .iter()
                            .filter_map(|p| p["text"].as_str())
                            .collect::<String>()
                    })
                    .unwrap_or_default()
            })
            .collect()
    };
    let developer = said("developer");
    assert!(
        developer.iter().any(|text| text.contains(&rules)),
        "a developer message holds the 20,000 characters intact"
    );
    let user = said("user");
    assert!(
        !user.iter().any(|text| text.contains("momo-bot")),
        "user: {user:?}"
    );
    assert!(
        user.iter().any(|text| text.trim() == "hello"),
        "user: {user:?}"
    );
    let _ = std::fs::remove_dir_all(home);
}
