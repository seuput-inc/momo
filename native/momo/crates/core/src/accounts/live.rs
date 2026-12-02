//! Account-scoped catalog probes. No prompt, turn, or host login is needed.
use super::types::AccountModelDescriptor as Model;
use crate::agent::backends::detect::{CliCommandSpec, build_tokio_command, spawn_managed_child};
use crate::agent::types::{BackendId, DirectApiProvider, ProviderCliKind};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

const LIMIT: u64 = 8 * 1024 * 1024;
const INVALID: &str = "Invalid model catalog response.";
type Rows = Result<Vec<Model>, String>;

fn strings(value: &Value, field: &str) -> Option<Vec<String>> {
    Some(
        value
            .as_array()?
            .iter()
            .filter_map(|v| v.as_str().or_else(|| v[field].as_str()).map(str::to_owned))
            .collect(),
    )
}

fn row(id: &str, name: &str, provider: &str, v: &Value) -> Model {
    let mut efforts = [
        "supportedReasoningEfforts",
        "supportedEffortLevels",
        "reasoning_efforts",
        "thinking",
    ]
    .iter()
    .find_map(|k| strings(&v[k], "reasoningEffort"))
    .unwrap_or_default();
    if let Some(capabilities) = v["capabilities"]["effort"].as_object() {
        efforts.extend(
            capabilities
                .iter()
                .filter(|(_, v)| v["supported"] == true)
                .map(|(level, _)| level.clone()),
        );
    }
    let fast = v["supportsFastMode"]
        .as_bool()
        .or(v["supports_fast_mode"].as_bool())
        .or(v["capabilities"]["fast_mode"]["supported"].as_bool());
    Model {
        id: id.into(),
        name: name.into(),
        provider: provider.into(),
        sub_provider: None,
        reasoning: !efforts.is_empty()
            || v["reasoning"] == true
            || v["supportsEffort"] == true
            || v["thinking"] == true
            || v["supported_parameters"].as_array().is_some_and(|params| {
                params
                    .iter()
                    .any(|p| p == "reasoning" || p == "reasoning_effort")
            })
            || v["capabilities"]["thinking"]["supported"] == true,
        reasoning_efforts: efforts,
        context_window: [
            "contextWindow",
            "context_window",
            "context_length",
            "max_input_tokens",
            "inputTokenLimit",
        ]
        .iter()
        .find_map(|k| v[k].as_u64()),
        service_tiers: fast
            .map(|enabled| {
                if enabled {
                    vec!["fast".to_owned()]
                } else {
                    vec![]
                }
            })
            .or_else(|| strings(&v["serviceTiers"], "id"))
            .or_else(|| strings(&v["service_tiers"], "id")),
        speed_modes: vec![],
    }
}

fn rows(list: &Value, backend: BackendId) -> Rows {
    let mut out = Vec::new();
    for v in list.as_array().ok_or(INVALID)? {
        if v["hidden"] == true
            || backend == BackendId::DirectApi(DirectApiProvider::Google)
                && v["supportedGenerationMethods"]
                    .as_array()
                    .is_some_and(|methods| !methods.iter().any(|m| m == "generateContent"))
        {
            continue;
        }
        let (id, provider) = match backend {
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode) => (
                v["resolvedModel"].as_str().or(v["value"].as_str()),
                "anthropic".into(),
            ),
            BackendId::ProviderCli(ProviderCliKind::Antigravity) => (
                v["modelId"].as_str().or(v["value"].as_str()),
                "google".into(),
            ),
            BackendId::ProviderCli(ProviderCliKind::Codex) => (
                v["model"].as_str().or(v["id"].as_str()),
                "openai-codex".into(),
            ),
            BackendId::Omp => (
                v["id"].as_str(),
                v["provider"].as_str().ok_or(INVALID)?.into(),
            ),
            BackendId::DirectApi(p) => (v["id"].as_str().or(v["name"].as_str()), p.to_string()),
            _ => return Err(INVALID.into()),
        };
        let id = id.filter(|id| !id.trim().is_empty()).ok_or(INVALID)?;
        let id = if backend == BackendId::DirectApi(DirectApiProvider::Google) {
            id.trim_start_matches("models/")
        } else {
            id
        };
        let name = ["displayName", "display_name", "name"]
            .iter()
            .find_map(|k| v[k].as_str())
            .unwrap_or(id);
        let mut model = row(id, name, &provider, v);
        if backend == BackendId::Omp {
            model.sub_provider = Some(provider);
        }
        if backend == BackendId::DirectApi(DirectApiProvider::OpenRouter) {
            model.sub_provider = id.split_once('/').map(|(p, _)| p.into());
        }
        out.push(model);
    }
    Ok(out)
}

fn acp_models(session: &Value) -> Rows {
    let options = session["configOptions"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let option = |category: &str, id: &str| {
        options
            .iter()
            .find(|o| o["category"] == category || o["id"] == id)
    };
    let family = option("model", "model");
    let list = session["models"]
        .get("availableModels")
        .filter(|v| v.as_array().is_some_and(|v| !v.is_empty()))
        .or_else(|| family.and_then(|f| f.get("options")))
        .ok_or(INVALID)?;
    let mut models = rows(list, BackendId::ProviderCli(ProviderCliKind::Antigravity))?;
    if let (Some(family), Some(thinking)) = (family, option("thought_level", "thinking_level")) {
        let levels = strings(&thinking["options"], "value").unwrap_or_default();
        let families = strings(&family["options"], "value").unwrap_or_default();
        for model in &mut models {
            // agy may expose concrete family-effort IDs alongside the family selector. A
            // reported level belongs to this concrete ID only if both selectors agree.
            if model.reasoning_efforts.is_empty() {
                if let Some(level) = levels.iter().find(|level| {
                    model
                        .id
                        .strip_suffix(level.as_str())
                        .and_then(|prefix| prefix.strip_suffix('-'))
                        .is_some_and(|base| families.iter().any(|id| id == base))
                }) {
                    model.reasoning_efforts.push(level.clone());
                } else if family["currentValue"] == model.id {
                    model.reasoning_efforts.clone_from(&levels);
                }
            }
            model.reasoning |= !model.reasoning_efforts.is_empty();
        }
    }
    Ok(models)
}

pub(super) async fn cli(
    binary: &Path,
    backend: BackendId,
    home: &Path,
    env: &BTreeMap<String, String>,
    windows: bool,
) -> Rows {
    let args: &[&str] = match backend {
        BackendId::ProviderCli(ProviderCliKind::Antigravity) => &["acp"],
        BackendId::ProviderCli(ProviderCliKind::Codex) => &["app-server"],
        BackendId::ProviderCli(ProviderCliKind::ClaudeCode) => &[
            "--print",
            "--verbose",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--no-session-persistence",
            "--strict-mcp-config",
            "--setting-sources",
            "user",
        ],
        BackendId::Omp => &["models", "refresh", "--json", "--no-extensions"],
        _ => return Err("No model catalog for this CLI.".into()),
    };
    let spec = CliCommandSpec::new(
        binary.into(),
        args.iter().map(|a| a.to_string()).collect(),
        windows,
    );
    let mut cmd = build_tokio_command(&spec, Some(home), env, &["CLAUDECODE"]);
    cmd.stderr(Stdio::null());
    let (mut child, mut tree) = spawn_managed_child(&mut cmd, "model catalog")
        .map_err(|_| "Could not start model catalog probe.")?;
    let stdin = child.stdin.take().ok_or(INVALID)?;
    let stdout = BufReader::new(child.stdout.take().ok_or(INVALID)?.take(LIMIT + 1));
    async fn exchange(
        backend: BackendId,
        mut stdin: tokio::process::ChildStdin,
        mut stdout: BufReader<tokio::io::Take<tokio::process::ChildStdout>>,
        child: &mut tokio::process::Child,
        cwd: &Path,
    ) -> Rows {
        match backend {
            BackendId::Omp => {
                drop(stdin);
                let mut text = String::new();
                stdout
                    .read_to_string(&mut text)
                    .await
                    .map_err(|_| INVALID)?;
                if text.len() as u64 > LIMIT || !child.wait().await.map_err(|_| INVALID)?.success()
                {
                    return Err("Model listing failed.".into());
                }
                rows(
                    &serde_json::from_str::<Value>(&text).map_err(|_| INVALID)?["models"],
                    backend,
                )
            }
            _ => {
                let codex = backend == BackendId::ProviderCli(ProviderCliKind::Codex);
                let acp = backend == BackendId::ProviderCli(ProviderCliKind::Antigravity);
                let first = if acp {
                    json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1,"clientCapabilities":{}}})
                } else if codex {
                    json!({"id":1,"method":"initialize","params":{"clientInfo":{"name":"momo","version":"1"}}})
                } else {
                    json!({"type":"control_request","request_id":"catalog","request":{"subtype":"initialize"}})
                };
                let mut request = first;
                let mut page_id = 1;
                let mut out = vec![];
                let mut cursors = HashSet::new();
                loop {
                    stdin
                        .write_all(format!("{request}\n").as_bytes())
                        .await
                        .map_err(|_| INVALID)?;
                    let reply = loop {
                        let mut line = String::new();
                        if stdout.read_line(&mut line).await.map_err(|_| INVALID)? == 0
                            || stdout.get_ref().limit() == 0
                        {
                            return Err(INVALID.into());
                        }
                        let v: Value = serde_json::from_str(&line).map_err(|_| INVALID)?;
                        if (acp || codex) && v["id"] == page_id
                            || (!codex && !acp) && v["response"]["request_id"] == "catalog"
                        {
                            break v;
                        }
                    };
                    if acp {
                        let result = reply.get("result").ok_or(INVALID)?;
                        if page_id == 1 {
                            page_id = 2;
                            request = json!({"jsonrpc":"2.0","id":2,"method":"session/new","params":{"cwd":cwd,"mcpServers":[]}});
                            continue;
                        }
                        return acp_models(result);
                    }
                    if !codex {
                        return rows(&reply["response"]["response"]["models"], backend);
                    }
                    let result = reply.get("result").ok_or(INVALID)?;
                    if page_id == 1 {
                        stdin
                            .write_all(b"{\"method\":\"initialized\"}\n")
                            .await
                            .map_err(|_| INVALID)?;
                    } else {
                        out.extend(rows(&result["data"], backend)?);
                        let Some(cursor) = result["nextCursor"].as_str() else {
                            return Ok(out);
                        };
                        if !cursors.insert(cursor.to_owned()) {
                            return Err(INVALID.into());
                        }
                    }
                    page_id += 1;
                    request = json!({"id":page_id,"method":"model/list","params":{"cursor":result["nextCursor"],"includeHidden":false}});
                }
            }
        }
    }
    let result = exchange(backend, stdin, stdout, &mut child, home).await;
    tree.terminate_and_wait(&mut child).await;
    result
}

pub(super) async fn direct(
    provider: DirectApiProvider,
    base: Option<&str>,
    key: Option<String>,
) -> Rows {
    use crate::agent::backends::direct_api::resolve_endpoint_url;
    let native_google = provider == DirectApiProvider::Google
        && base.is_none_or(|url| url.trim_end_matches('/').ends_with("/v1beta"));
    let endpoint = resolve_endpoint_url(provider, base);
    let base = if native_google {
        base.unwrap_or("https://generativelanguage.googleapis.com/v1beta")
            .trim_end_matches('/')
    } else {
        ["/messages", "/responses", "/chat/completions"]
            .iter()
            .find_map(|suffix| endpoint.strip_suffix(suffix))
            .ok_or(INVALID)?
    };
    super::validate_account_custom_base_url(base, key.is_some())?;
    let url = url::Url::parse(&format!("{base}/models")).map_err(|_| INVALID)?;
    let mut headers = vec![];
    let bearer;
    if let Some(key) = &key {
        if provider == DirectApiProvider::Anthropic {
            headers.extend([
                ("x-api-key", key.as_str()),
                ("anthropic-version", "2023-06-01"),
            ]);
        } else if native_google {
            headers.push(("x-goog-api-key", key.as_str()));
        } else {
            bearer = format!("Bearer {key}");
            headers.push(("authorization", &bearer));
        }
    }
    let mut next = url.clone();
    let mut out = vec![];
    let mut cursors = HashSet::new();
    loop {
        let response = crate::http::send_once(crate::http::Request {
            url: next.as_str(),
            headers: &headers,
            proxy: None,
            body: None,
        })
        .await
        .map_err(|_| "Could not reach the models endpoint.")?;
        if !(200..300).contains(&response.status) {
            return Err(format!(
                "Models endpoint returned HTTP {}.",
                response.status
            ));
        }
        let v: Value = serde_json::from_slice(&response.body).map_err(|_| INVALID)?;
        out.extend(rows(
            if native_google {
                &v["models"]
            } else {
                &v["data"]
            },
            BackendId::DirectApi(provider),
        )?);
        let (param, cursor) = if native_google {
            ("pageToken", v["nextPageToken"].as_str())
        } else if v["has_more"] == true {
            ("after_id", Some(v["last_id"].as_str().ok_or(INVALID)?))
        } else {
            break;
        };
        let Some(cursor) = cursor else {
            break;
        };
        if !cursors.insert(cursor.to_owned()) || cursors.len() > 100 {
            return Err(INVALID.into());
        }
        next = url.clone();
        next.query_pairs_mut().append_pair(param, cursor);
    }
    Ok(out)
}
