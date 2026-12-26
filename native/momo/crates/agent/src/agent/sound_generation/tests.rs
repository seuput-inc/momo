use super::*;
use crate::agent::{SessionSpec, backends::codex_shared::CodexServerKey};
use crate::relock::Relock;
use serde_json::Value;
use std::{collections::VecDeque, fs, sync::Mutex};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const ID: &str = "audiogen_123456789abcdef0123456789abcdef0";
const URL: &str = "https://sdmnttest.oaiusercontent.com/clip?sig=private";
const THREAD: &str = "sound-thread";

fn wav() -> Vec<u8> {
    // 0.1 seconds of stereo PCM, including an odd-sized, padded metadata chunk.
    let data = 19_200u32;
    let mut bytes = b"RIFF".to_vec();
    bytes.extend((46 + data).to_le_bytes());
    bytes.extend(b"WAVEfmt \x10\0\0\0\x01\0\x02\0");
    bytes.extend(48_000u32.to_le_bytes());
    bytes.extend(192_000u32.to_le_bytes());
    bytes.extend(b"\x04\0\x10\0JUNK\x01\0\0\0x\0data");
    bytes.extend(data.to_le_bytes());
    bytes.resize(bytes.len() + data as usize, 0);
    bytes
}

fn discovery() -> Value {
    json!({"data":[{"name":"codex_apps","tools":{
        "sound.generate_audio": {"name":"sound.generate_audio"},
        "sound.extend_audio": {"name":"sound.extend_audio","inputSchema":{"properties":{"voice_id":{}}}},
        "sound.list_voices": {"name":"sound.list_voices"},
        "sound.get_audio_result": {"name":"sound.get_audio_result"}
    }}]})
}

fn ready() -> Vec<Value> {
    vec![
        json!({"account":{"type":"chatgpt"}}),
        json!({"thread":{"id":THREAD}, "approvalPolicy":"never","approvalsReviewer":"user",
            "sandbox":{"type":"readOnly","networkAccess":false}}),
        discovery(),
    ]
}

fn completed() -> Value {
    json!({"content":[
        {"type":"resource_link","uri":"sediment://state","mimeType":"application/octet-stream"},
        {"type":"resource_link","uri":"sediment://wav","mimeType":"audio/wav",
         "name":"music-0.1s-123456789abc.wav","size":wav().len(),"_meta":{"openai/downloadUrl":URL}},
        {"type":"text","text":format!("Task ID: {ID}")}
    ], "structuredContent":null, "isError":false})
}

struct Run {
    answer: Result<String, String>,
    calls: Vec<Value>,
}

impl Run {
    fn tools(&self) -> Vec<&str> {
        self.calls
            .iter()
            .filter_map(|c| c["params"]["tool"].as_str())
            .collect()
    }

    fn result(&self) -> Value {
        let text = self.answer.as_ref().unwrap();
        assert!(!text.contains("sig=") && !text.contains("sediment://"));
        serde_json::from_str(text).unwrap()
    }
}

fn registry(home: &Path, count: usize) -> AccountRegistry {
    let registry = AccountRegistry::new(home).with_host_home(home.join("host"));
    let accounts: Vec<_> = (0..=count).map(|i| {
        let id = format!("fixture{i}");
        let path = format!("codex/{id}");
        fs::create_dir_all(home.join("accounts").join(&path)).unwrap();
        json!({
            "id":id, "kind":"provider_cli", "backend":{"kind":"provider_cli","provider":"codex"},
            "label":id, "enabled":i != 0, "status":{"state":"ready"},"createdAtMs":1,"updatedAtMs":1,
            "storageSpec":{"kind":"managed_cli_home","isolated":true,"relative_dir":path,"env_var":"CODEX_HOME"},
            "modelsSource":"fallback","cachedModels":[]
        })
    }).collect();
    fs::write(
        registry.accounts_file(),
        json!({"version":2,"revision":1,"accounts":accounts}).to_string(),
    )
    .unwrap();
    registry
}

async fn run(
    root: &Path,
    args: Value,
    count: usize,
    replies: Vec<Value>,
    bytes: impl Into<Option<Vec<u8>>>,
) -> Run {
    let home = tempfile::tempdir().unwrap();
    run_with_registry(
        &registry(home.path(), count),
        root,
        args,
        replies,
        bytes.into(),
    )
    .await
}

// Real pool, framing, handshake, request IDs, timeouts and shutdown. Only the
// child pipes and the final HTTPS GET are replaced. No CLI, profile or keychain.
async fn run_with_registry(
    registry: &AccountRegistry,
    root: &Path,
    args: Value,
    replies: Vec<Value>,
    bytes: Option<Vec<u8>>,
) -> Run {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let calls = Arc::clone(&requests);
    let script = Arc::new(Mutex::new(VecDeque::from(replies)));
    let servers = Arc::new(Mutex::new(Vec::new()));
    let jobs = Arc::clone(&servers);
    let io = CodexAppServerIo::Loopback(Arc::new(move || {
        let (client, server) = tokio::io::duplex(64 * 1024);
        let calls = Arc::clone(&calls);
        let script = Arc::clone(&script);
        jobs.relock().push(tokio::spawn(async move {
            let mut server = BufReader::new(server);
            let mut line = String::new();
            while server.read_line(&mut line).await.unwrap() > 0 {
                let req: Value = serde_json::from_str(&line).unwrap();
                calls.relock().push(req.clone());
                line.clear();
                let reply = match req["method"].as_str().unwrap() {
                    "initialize" => json!({}),
                    "initialized" => continue,
                    "account/read"
                    | "thread/start"
                    | "mcpServerStatus/list"
                    | "mcpServer/tool/call" => script.relock().pop_front().expect("unexpected RPC"),
                    _ => panic!("unexpected method: {}", req["method"]),
                };
                if reply.is_null() {
                    continue; // deliberately withhold the reply
                }
                let mut frame = json!({"jsonrpc":"2.0","id":req["id"]});
                let field = if reply.get("code").is_some() {
                    "error"
                } else {
                    "result"
                };
                frame[field] = reply;
                server
                    .write_all(format!("{frame}\n").as_bytes())
                    .await
                    .unwrap();
            }
        }));
        client
    }));
    let pool = CodexSharedServerPool::new(io, Duration::ZERO);
    let answer = generate_with(
        registry,
        root,
        serde_json::from_value(args).unwrap(),
        |id, scratch| {
            assert_ne!(id, "fixture0");
            assert!(!scratch.starts_with(root));
            let spec = SessionSpec::new(id, scratch);
            let key = CodexServerKey::from_spec("mock".into(), false, &spec, pool.pool_revision());
            pool.acquire(key, None)
        },
        |url| async move {
            assert_eq!(url, URL);
            match bytes {
                Some(bytes) => Ok(bytes),
                None => std::future::pending().await, // withhold the download
            }
        },
    )
    .await;
    let jobs = std::mem::take(&mut *servers.relock());
    for job in jobs {
        job.await.unwrap();
    }
    let calls = std::mem::take(&mut *requests.relock());
    Run { answer, calls }
}

#[tokio::test]
async fn direct_effect_discovers_sound_and_publishes_original_wav_without_an_llm_turn() {
    let folder = tempfile::tempdir().unwrap();
    let mut replies = ready();
    replies.push(completed());
    let run = run(
        folder.path(),
        json!({"prompt":"wood click","seconds":0.1,"output_path":"fx/tap.wav"}),
        1,
        replies,
        wav(),
    )
    .await;
    let result = run.result();
    assert_eq!(
        run.calls
            .iter()
            .map(|c| c["method"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "initialize",
            "initialized",
            "account/read",
            "thread/start",
            "mcpServerStatus/list",
            "mcpServer/tool/call"
        ]
    );
    assert_eq!(
        run.calls[0]["params"]["capabilities"]["experimentalApi"],
        true
    );
    assert_eq!(run.calls[2]["params"]["refreshToken"], false);
    let start = &run.calls[3]["params"];
    assert_eq!(start["approvalPolicy"], "never");
    assert_eq!(start["sandbox"], "read-only");
    assert_eq!(start["ephemeral"], true);
    assert_eq!(
        run.calls[4]["params"],
        json!({"threadId":THREAD,"serverName":"codex_apps","connectorId":"connector_openai_audiogen","detail":"toolsAndAuthOnly"})
    );
    assert_eq!(
        run.calls[5]["params"],
        json!({"threadId":THREAD,"server":"codex_apps","tool":"sound.generate_audio",
        "arguments":{"caption":{"description":"wood click"},"seconds":0.1}})
    );
    let path = folder.path().canonicalize().unwrap().join("fx/tap.wav");
    assert_eq!(fs::read(&path).unwrap(), wav());
    assert_eq!(
        result,
        json!({
            "path":path,"bytes":wav().len(),"duration":0.1,"format":"wav","mimeType":"audio/wav",
            "sampleRate":48000,"bitsPerSample":16,"channels":2,"encoding":"PCM",
            "accountId":"fixture1","generation_id":ID,"provider":"OpenAI Sound"
        })
    );
}

#[tokio::test(start_paused = true)]
async fn pending_follows_the_original_receipt_and_default_destination() {
    let folder = tempfile::tempdir().unwrap();
    let mut replies = ready();
    replies.extend([
        json!({"content":[{"type":"text","text":format!("Task ID: {ID}")}]}),
        json!({"structuredContent":{"task_id":ID,"status":"pending","retry_after_seconds":20}}),
        completed(),
    ]);
    let run = run(folder.path(), json!({"prompt":"rain"}), 1, replies, wav()).await;
    let result = run.result();
    assert_eq!(
        run.tools(),
        [
            "sound.generate_audio",
            "sound.get_audio_result",
            "sound.get_audio_result"
        ]
    );
    for call in &run.calls[6..] {
        assert_eq!(call["params"]["arguments"], json!({"task_id":ID}));
    }
    assert_eq!(run.calls[5]["params"]["arguments"]["seconds"], 5.);
    let path = Path::new(result["path"].as_str().unwrap());
    assert_eq!(
        path.parent().unwrap(),
        folder.path().canonicalize().unwrap()
    );
    assert!(
        path.file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("sound-")
    );
    assert_eq!(path.extension().unwrap(), "wav");
    assert_eq!(fs::read(path).unwrap(), wav());
}

#[tokio::test]
async fn speech_selects_only_public_voices_or_reuses_the_selected_voice() {
    let folder = tempfile::tempdir().unwrap();
    for supplied in [true, false] {
        let mut replies = ready();
        let mut args = json!({"prompt":"calm narration","transcript":"Hello there!","seconds":2.4});
        if supplied {
            args["voice_id"] = json!("voice_calm");
        } else {
            replies.push(
                json!({"structuredContent":{"source":"voicecaster","total":2,"voices":[
                    {"voice_id":"voice_calm","description":"Calm narration"},
                    {"voice_id":"voice_fast","description":"Fast radio talk"}
                ]}}),
            );
        }
        replies.push(completed());
        let run = run(folder.path(), args, 1, replies, wav()).await;
        assert_eq!(run.result()["voice_id"], "voice_calm");
        if supplied {
            assert_eq!(run.tools(), ["sound.extend_audio"]);
        } else {
            assert_eq!(run.tools(), ["sound.list_voices", "sound.extend_audio"]);
            assert_eq!(
                run.calls[5]["params"]["arguments"],
                json!({"source":"voicecaster"})
            );
        }
        assert_eq!(
            run.calls.last().unwrap()["params"]["arguments"],
            json!({
                "caption":{"description":"calm narration"},"seconds":2.4,"voice_id":"voice_calm",
                "transcript":[{"start":0,"end":2.4,"text":"Hello there!"}]
            })
        );
    }
}

#[tokio::test]
async fn subscription_only_skips_disabled_unsupported_and_missing_sound_before_submission() {
    let folder = tempfile::tempdir().unwrap();
    let prompt = json!({"prompt":"waves"});
    let disabled = run(folder.path(), prompt.clone(), 0, vec![], wav()).await;
    assert_eq!(disabled.answer.unwrap_err(), ACCOUNT);
    assert!(disabled.calls.is_empty());

    let key = json!({"account":{"type":"apiKey"}});
    let unsupported = run(folder.path(), prompt.clone(), 1, vec![key.clone()], wav()).await;
    assert_eq!(unsupported.answer.unwrap_err(), ACCOUNT);
    assert_eq!(unsupported.calls.len(), 3);

    let mut missing = ready();
    missing[2]["data"][0]["name"] = json!("other");
    let absent = run(folder.path(), prompt.clone(), 1, missing.clone(), wav()).await;
    assert!(absent.tools().is_empty());
    assert_eq!(absent.answer.unwrap_err(), PLUGIN);

    let mut replies = vec![key];
    replies.extend(missing);
    replies.extend(ready());
    replies.push(completed());
    let supported = run(folder.path(), prompt, 3, replies, wav()).await;
    assert_eq!(supported.result()["accountId"], "fixture3");
    assert_eq!(supported.tools(), ["sound.generate_audio"]);
}

#[tokio::test]
async fn rotation_preserves_usage_and_skips_exhausted_and_already_tried_accounts() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let registry = registry(home.path(), 3);
    let book = crate::usage::book_for_dir(home.path());
    let now = crate::clock::now_ms();
    let reading = crate::usage::normalize::codex_reading(
        &json!({"planType":"plus","primary":{"usedPercent":42,"windowDurationMins":300}}),
        now,
    )
    .unwrap();
    // The disabled account still owns its history. The first enabled login
    // is cooling down, the next has only a key, and the last can use Sound.
    book.record_reading("fixture0", reading, now);
    book.cool_down("fixture0", "codex", now + 60_000);
    book.cool_down("fixture1", "codex", now + 60_000);
    let mut replies = vec![json!({"account":{"type":"apiKey"}})];
    replies.extend(ready());
    replies.push(completed());
    let run = run_with_registry(
        &registry,
        folder.path(),
        json!({"prompt":"waves"}),
        replies,
        Some(wav()),
    )
    .await;
    assert_eq!(run.result()["accountId"], "fixture3");
    assert_eq!(run.tools(), ["sound.generate_audio"]);
    assert_eq!(book.account_plan_tier("fixture0").as_deref(), Some("Plus"));
    assert_eq!(
        book.active_cooldowns(now)["fixture0"]["codex"],
        now + 60_000
    );
    assert!(book.assignments_snapshot().contains_key("fixture2"));
}

#[tokio::test]
async fn a_wider_sandbox_stops_before_discovery_or_generation() {
    let folder = tempfile::tempdir().unwrap();
    let mut replies = ready();
    replies[1]["sandbox"]["networkAccess"] = json!(true);
    let run = run(folder.path(), json!({"prompt":"chime"}), 1, replies, wav()).await;
    assert!(run.answer.as_ref().unwrap_err().contains("read-only"));
    assert_eq!(run.calls.last().unwrap()["method"], "thread/start");
    assert!(run.tools().is_empty());
}

#[tokio::test(start_paused = true)]
async fn timeouts_before_and_after_submission_report_the_correct_recovery() {
    let folder = tempfile::tempdir().unwrap();
    let args = json!({"prompt":"a gentle voice", "transcript":"Hello"});
    let mut replies = ready();
    replies.push(Value::Null);
    let lookup = run(folder.path(), args, 1, replies, wav()).await;
    assert_eq!(lookup.tools(), ["sound.list_voices"]);
    assert_eq!(lookup.answer.unwrap_err(), DISCOVERY_TIMEOUT);

    let mut replies = ready();
    replies.push(completed());
    let download = run(folder.path(), json!({"prompt":"rain"}), 2, replies, None).await;
    assert_eq!(download.tools(), ["sound.generate_audio"]);
    assert_eq!(download.answer.unwrap_err(), DOWNLOAD_TIMEOUT);
    assert_eq!(folder.path().read_dir().unwrap().count(), 0);
}

#[tokio::test(start_paused = true)]
async fn quota_blocks_errors_and_timeouts_never_leak_or_trigger_a_second_submission() {
    let folder = tempfile::tempdir().unwrap();
    for (reply, message) in [
        (
            json!({"code":-32000,"message":"resource_exhausted private detail"}),
            QUOTA,
        ),
        (
            json!({"isError":true,"content":[{"type":"text","text":"429 rate limit private detail"}]}),
            QUOTA,
        ),
        (
            json!({"isError":true,"content":[{"type":"text","text":"moderation_blocked private detail"}]}),
            "Sound blocked this clip.",
        ),
        (
            json!({"structuredContent":{"status":"failed","message":"private detail"}}),
            "Sound could not generate this clip. Check the request and your Sound history.",
        ),
        (
            json!({"code":-32000,"message":"403 not entitled, task audiogen_4290f8"}),
            ACCESS,
        ),
        (Value::Null, TIMEOUT),
    ] {
        let mut replies = ready();
        replies.push(reply);
        let run = run(folder.path(), json!({"prompt":"waves"}), 2, replies, wav()).await;
        assert_eq!(run.tools(), ["sound.generate_audio"]);
        assert_eq!(run.answer.unwrap_err(), message);
    }
    assert_eq!(folder.path().read_dir().unwrap().count(), 0);
}

#[tokio::test]
async fn invalid_inputs_never_start_a_server_or_overwrite_a_file() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("work");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("old.wav"), "keep").unwrap();
    for args in [
        json!({"prompt":"sound","output_path":"../escape.wav"}),
        json!({"prompt":"sound","output_path":root.path().join("escape.wav")}),
        json!({"prompt":"sound","output_path":"old.wav"}),
        json!({"prompt":"sound","output_path":"wrong.mp3"}),
        json!({"prompt":"sound","output_path":"old.wav/clip.wav"}),
        json!({"prompt":"sound","seconds":0.11}),
        json!({"prompt":"sound","voice_id":"voice_a"}),
        json!({"prompt":"sound","voice_id":"bad","transcript":"hey"}),
    ] {
        let run = run(&folder, args, 1, vec![], wav()).await;
        assert!(run.answer.is_err());
        assert!(run.calls.is_empty());
    }
    let output = Output::prepare(&folder, Some("race.wav")).unwrap();
    fs::write(folder.join("race.wav"), "keep").unwrap();
    assert!(
        output
            .save("sound", "wav", |f| f.write_all(&wav()))
            .is_err()
    );
    for path in ["old.wav", "race.wav"] {
        assert_eq!(fs::read_to_string(folder.join(path)).unwrap(), "keep");
    }
    assert_eq!(folder.read_dir().unwrap().count(), 2);
}

#[cfg(unix)]
#[test]
fn links_and_directory_replacement_cannot_escape_the_workspace() {
    use std::os::unix::fs::symlink;
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("work");
    fs::create_dir(&folder).unwrap();
    let target = "assets/clip.wav";
    let output = Output::prepare(&folder, Some(target)).unwrap();
    symlink(root.path(), folder.join("assets")).unwrap();
    assert!(Output::prepare(&folder, Some(target)).is_err());
    assert!(
        output
            .save("sound", "wav", |f| f.write_all(&wav()))
            .is_err()
    );
    assert!(!root.path().join("clip.wav").exists());
    symlink("missing", folder.join("dangling")).unwrap();
    assert!(Output::prepare(&folder, Some("dangling/clip.wav")).is_err());
}

#[tokio::test]
async fn invalid_links_sizes_and_malformed_audio_are_never_published() {
    let folder = tempfile::tempdir().unwrap();
    for url in [
        "http://sdmntabc.oaiusercontent.com/clip",
        "https://sdmntabc.oaiusercontent.com.invalid/clip",
        "https://sdmntabc.oaiusercontent.com@127.0.0.1/clip",
        "https://sdmntabc.oaiusercontent.com:8443/clip",
        "https://127.0.0.1/clip",
    ] {
        let mut track = completed();
        track["content"][1]["_meta"]["openai/downloadUrl"] = json!(url);
        let mut replies = ready();
        replies.push(track);
        let run = run(folder.path(), json!({"prompt":"bell"}), 1, replies, wav()).await;
        assert_eq!(run.answer.unwrap_err(), DOWNLOAD);
    }
    let mut broken = wav();
    broken[0] = 0;
    for data in [vec![0; 44], broken] {
        let mut replies = ready();
        replies.push(completed());
        let run = run(folder.path(), json!({"prompt":"bell"}), 1, replies, data).await;
        assert_eq!(run.answer.unwrap_err(), INVALID);
    }
    assert_eq!(folder.path().read_dir().unwrap().count(), 0);
}

#[test]
fn malformed_pcm_cannot_supply_duration_or_panic() {
    let bytes = wav();
    for end in 0..55 {
        assert!(wav::inspect(&bytes[..end]).is_err());
    }
    for (offset, value) in [
        (16, 255),
        (20, 3),
        (22, 0),
        (24, 42),
        (28, 7),
        (32, 0),
        (34, 63),
        (50, 255),
    ] {
        let mut bad = bytes.clone();
        bad[offset] = value;
        assert!(wav::inspect(&bad).is_err(), "offset {offset}");
    }
}
