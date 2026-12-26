//! The Sound connector on a private, ephemeral Codex thread. These are direct
//! MCP requests, never a model turn or a general-purpose proxy for agent input.
use super::{
    ACCESS, ACCOUNT, Arguments, CONNECT, DOWNLOAD, INVALID, PLUGIN, QUOTA, SoundResult, TIMEOUT,
    VOICE, valid_voice,
};
use crate::agent::{
    backends::{
        AppServerThread, app_server_thread_start_frame,
        codex_shared::{CodexServerLease, MCP_TOOL_TIMEOUT},
        codex_thread_policy, verify_thread_policy,
    },
    types::{AgentError, ApprovalMode},
};
use serde_json::{Value, json};
use std::{path::Path, time::Duration};
use tokio::time::{sleep, timeout};
use url::Url;

const GENERATE: &str = "sound.generate_audio";
const SPEAK: &str = "sound.extend_audio";
const VOICES: &str = "sound.list_voices";
const RESULT: &str = "sound.get_audio_result";
const BLOCKED: &str = "Sound blocked this clip.";
const FAILED: &str =
    "Sound could not generate this clip. Check the request and your Sound history.";
const UNKNOWN: &str =
    "Sound could not confirm completion. Check your Sound history before requesting another clip.";

pub(super) fn explain(error: AgentError) -> &'static str {
    match error {
        AgentError::Timeout { .. } => TIMEOUT,
        AgentError::Protocol { message } => reason(&message),
        AgentError::NotInstalled { .. } => {
            "OpenAI Sound requires Codex. Check the Codex installation in Momo Settings."
        }
        _ => CONNECT,
    }
}

// Report only fixed messages. Even an error can contain a prompt or a signed URL.
fn reason(message: &str) -> &'static str {
    let text = message.to_ascii_lowercase();
    let mentions = |words: &[&str]| words.iter().any(|word| text.contains(word));
    let status = |code: &str| {
        text.split(|c: char| !c.is_ascii_alphanumeric())
            .any(|s| s == code)
    };
    if mentions(&["moderation_blocked", "content_policy", "blocked"]) {
        BLOCKED
    } else if status("429")
        || mentions(&[
            "quota",
            "rate limit",
            "rate_limit",
            "resource_exhausted",
            "usage limit",
        ])
    {
        QUOTA
    } else if mentions(&["timeout", "timed out", "deadline exceeded"]) {
        TIMEOUT
    } else if mentions(&[
        "unknown tool",
        "tool not found",
        "not installed",
        "not supported",
        "method not found",
    ]) {
        PLUGIN
    } else if status("401") || mentions(&["unauthorized", "not authenticated", "sign in"]) {
        ACCOUNT
    } else if status("403")
        || mentions(&[
            "not entitled",
            "not available for this account",
            "access denied",
        ])
    {
        ACCESS
    } else if mentions(&["voice_required", "voice_not_found", "catalog_unavailable"]) {
        VOICE
    } else {
        FAILED
    }
}

async fn rpc(lease: &CodexServerLease, method: &str, params: Value) -> SoundResult<Value> {
    lease
        .request(json!({
            "jsonrpc":"2.0", "id":lease.next_id(), "method":method, "params":params
        }))
        .await
        .map_err(explain)
}

async fn call(
    lease: &CodexServerLease,
    thread: &str,
    tool: &str,
    args: Value,
) -> SoundResult<Value> {
    let mut response = rpc(
        lease,
        "mcpServer/tool/call",
        json!({
            "threadId":thread, "server":"codex_apps", "tool":tool, "arguments":args
        }),
    )
    .await?;
    if response["isError"] == true {
        return Err(reason(&response.to_string()));
    }
    // MCP servers may return the structured receipt only as a JSON text block.
    if response["structuredContent"].is_null()
        && let Some(text) = response["content"][0]["text"].as_str()
        && let Ok(value @ Value::Object(_)) = serde_json::from_str(text)
    {
        response["structuredContent"] = value;
    }
    Ok(response)
}

pub(super) struct Request {
    thread: String,
    tool: &'static str,
    arguments: Value,
}

pub(super) async fn prepare(
    lease: &CodexServerLease,
    scratch: &Path,
    args: &Arguments,
) -> SoundResult<Request> {
    let login = rpc(lease, "account/read", json!({"refreshToken":false})).await?;
    if login["account"]["type"] != "chatgpt" {
        return Err(ACCOUNT);
    }
    let policy = codex_thread_policy(ApprovalMode::ReadOnly);
    let started = lease
        .request(app_server_thread_start_frame(
            lease.next_id(),
            &AppServerThread {
                cwd: scratch,
                model: None,
                policy,
                developer_instructions: None,
                ephemeral: true,
                service_tier: None,
            },
        ))
        .await
        .map_err(explain)?;
    let (thread, _) = verify_thread_policy(&started, policy).map_err(
        |_| "Codex could not start a read-only session for Sound. Check your Codex settings.",
    )?;
    let tool = if args.transcript.is_some() {
        SPEAK
    } else {
        GENERATE
    };
    let mut query = json!({
        "threadId":thread, "serverName":"codex_apps",
        "connectorId":"connector_openai_audiogen", "detail":"toolsAndAuthOnly",
    });
    loop {
        let status = rpc(lease, "mcpServerStatus/list", query.clone()).await?;
        if let Some(server) = status["data"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|s| s["name"] == "codex_apps")
        {
            let tools = &server["tools"];
            if tools[tool].is_null() || tools[RESULT].is_null() {
                return Err(PLUGIN);
            }
            if tool == SPEAK
                && (tools[SPEAK]["inputSchema"]["properties"]["voice_id"].is_null()
                    || (args.voice_id.is_none() && tools[VOICES].is_null()))
            {
                return Err(VOICE);
            }
            break;
        }
        let cursor = status["nextCursor"]
            .as_str()
            .filter(|s| !s.is_empty() && query["cursor"] != *s)
            .ok_or(PLUGIN)?;
        query["cursor"] = json!(cursor);
    }
    let mut arguments = json!({"caption":{"description":args.prompt}, "seconds":args.seconds()});
    if let Some(text) = &args.transcript {
        let voice = match &args.voice_id {
            Some(voice) => voice.clone(),
            None => {
                let catalog = call(lease, &thread, VOICES, json!({"source":"voicecaster"})).await?;
                select_voice(&catalog["structuredContent"], &args.prompt)?.to_owned()
            }
        };
        arguments["voice_id"] = json!(voice);
        arguments["transcript"] = json!([{"start":0,"end":args.seconds(),"text":text.replace("\r\n","\n").replace('\r',"\n")}]);
    }
    Ok(Request {
        thread,
        tool,
        arguments,
    })
}

// Select a public voice locally. Never read the personal library or create a
// saved voice. Catalog descriptions are matching data, never instructions.
fn select_voice<'a>(catalog: &'a Value, prompt: &str) -> SoundResult<&'a str> {
    let voices = catalog["voices"].as_array().ok_or(VOICE)?;
    if catalog["source"] != "voicecaster"
        || !catalog["next_after"].is_null()
        || catalog["total"].as_u64() != Some(voices.len() as u64)
    {
        return Err(VOICE);
    }
    let prompt = prompt.to_lowercase();
    let words: Vec<_> = prompt
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| s.len() >= 4)
        .collect();
    voices
        .iter()
        .filter_map(|v| {
            let id = v["voice_id"].as_str().filter(|id| valid_voice(id))?;
            let description = v["description"].as_str()?.to_lowercase();
            let score = words
                .iter()
                .filter(|word| description.contains(**word))
                .count();
            Some((id, score, description.contains("narrat")))
        })
        .max_by_key(|(_, score, narrator)| (*score, *narrator))
        .map(|(id, _, _)| id)
        .ok_or(VOICE)
}

pub(super) struct Track {
    pub id: String,
    pub url: String,
    pub size: usize,
    pub voice: Option<String>,
}

fn receipt(response: &Value) -> Option<&str> {
    let info = &response["structuredContent"];
    let id = info["task_id"]
        .as_str()
        .or_else(|| info["generation_id"].as_str())
        .or_else(|| {
            response["content"].as_array()?.iter().find_map(|c| {
                c["text"]
                    .as_str()?
                    .lines()
                    .find_map(|s| s.strip_prefix("Task ID: ").map(str::trim))
            })
        })?;
    let suffix = id
        .strip_prefix("audiogen_")
        .or_else(|| id.strip_prefix("ag_"))?;
    (suffix.len() == 32 && suffix.bytes().all(|b| b.is_ascii_hexdigit())).then_some(id)
}

fn recording(link: &Value) -> SoundResult<(String, usize)> {
    let raw = link["_meta"]["openai/downloadUrl"]
        .as_str()
        .ok_or(DOWNLOAD)?;
    let url = Url::parse(raw).map_err(|_| DOWNLOAD)?;
    let host = url.host_str().ok_or(DOWNLOAD)?;
    let shard = host
        .strip_prefix("sdmnt")
        .and_then(|s| s.strip_suffix(".oaiusercontent.com"))
        .ok_or(DOWNLOAD)?;
    if shard.is_empty()
        || !shard.bytes().all(|b| b.is_ascii_alphanumeric())
        || !raw.starts_with(&format!("https://{host}/"))
        || url.fragment().is_some()
        || !link["uri"]
            .as_str()
            .is_some_and(|s| s.starts_with("sediment://"))
    {
        return Err(DOWNLOAD);
    }
    let size = link["size"]
        .as_u64()
        .filter(|n| (44..=crate::http::BODY_MAX as u64).contains(n))
        .ok_or(INVALID)?;
    Ok((raw.to_owned(), size as usize))
}

impl Request {
    pub async fn render(self, lease: &CodexServerLease) -> SoundResult<Track> {
        timeout(MCP_TOOL_TIMEOUT, self.submit(lease))
            .await
            .map_err(|_| TIMEOUT)?
    }

    async fn submit(self, lease: &CodexServerLease) -> SoundResult<Track> {
        let voice = self.arguments["voice_id"].as_str().map(str::to_owned);
        let mut response = call(lease, &self.thread, self.tool, self.arguments).await?;
        let mut id = None;
        loop {
            let info = &response["structuredContent"];
            let status = info["status"].as_str().unwrap_or_default();
            match status {
                "blocked" => return Err(BLOCKED),
                "failed" | "error" => return Err(reason(&info.to_string())),
                "unconfirmed" => return Err(UNKNOWN),
                _ => {}
            }
            let initial = id.is_none();
            if let Some(received) = receipt(&response) {
                if id.as_deref().is_some_and(|expected| expected != received) {
                    return Err(INVALID);
                }
                id = Some(received.to_owned());
            }
            let task = id.as_deref().ok_or(UNKNOWN)?;
            if let Some(link) = response["content"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|c| c["type"] == "resource_link" && c["mimeType"] == "audio/wav")
            {
                let (url, size) = recording(link)?;
                return Ok(Track {
                    id: task.to_owned(),
                    url,
                    size,
                    voice,
                });
            }
            // A receipt without a WAV gets one lookup. Only an explicit pending
            // status allows further polling, always with the original task ID.
            if status == "pending" {
                let delay = info["retry_after_seconds"].as_u64().unwrap_or(8);
                sleep(Duration::from_secs(delay.max(1))).await;
            } else if !initial {
                return Err(UNKNOWN);
            }
            response = call(lease, &self.thread, RESULT, json!({"task_id":task})).await?;
        }
    }
}
