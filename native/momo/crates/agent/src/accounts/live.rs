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

fn row(id: &str, provider: &str, v: &Value, known: Option<&Model>) -> Model {
    let reported_efforts = [
        "supportedReasoningEfforts",
        "supportedEffortLevels",
        "reasoning_efforts",
        "thinking",
    ]
    .iter()
    .find_map(|k| strings(&v[k], "reasoningEffort"));
    let capabilities = v["capabilities"]["effort"].as_object();
    let has_effort_info = reported_efforts.is_some() || capabilities.is_some();
    let mut efforts = reported_efforts.unwrap_or_default();
    if let Some(capabilities) = capabilities {
        efforts.extend(
            capabilities
                .iter()
                .filter(|(_, v)| v["supported"] == true)
                .map(|(level, _)| level.clone()),
        );
    }
    efforts.retain(|level| level != "auto");
    let fast = v["supportsFastMode"]
        .as_bool()
        .or(v["supports_fast_mode"].as_bool())
        .or(v["capabilities"]["fast_mode"]["supported"].as_bool());
    let reasoning = [
        has_effort_info.then_some(!efforts.is_empty()),
        v["reasoning"].as_bool(),
        v["supportsEffort"].as_bool(),
        v["thinking"].as_bool(),
        v["supported_parameters"].as_array().map(|params| {
            params
                .iter()
                .any(|p| p == "reasoning" || p == "reasoning_effort")
        }),
        v["capabilities"]["thinking"]["supported"].as_bool(),
    ]
    .into_iter()
    .flatten()
    .reduce(|a, b| a || b)
    .unwrap_or_else(|| known.is_some_and(|m| m.reasoning));
    let name = ["displayName", "display_name", "name"]
        .iter()
        .find_map(|k| v[k].as_str())
        .or_else(|| known.map(|m| m.name.as_str()))
        .unwrap_or(id);
    Model {
        id: id.into(),
        name: name.into(),
        provider: provider.into(),
        sub_provider: None,
        reasoning,
        reasoning_efforts: efforts,
        context_window: [
            "contextWindow",
            "context_window",
            "context_length",
            "max_input_tokens",
            "inputTokenLimit",
        ]
        .iter()
        .find_map(|k| v[k].as_u64())
        .or_else(|| known.and_then(|m| m.context_window)),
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
        aliases: Vec::new(),
    }
}

fn openai_non_chat(id: &str) -> bool {
    // Classify a fine-tune by its base model, independent of its owner's chosen suffix.
    let id = id
        .strip_prefix("ft:")
        .and_then(|s| s.split(':').next())
        .unwrap_or(id);
    [
        "tts-",
        "whisper-",
        "dall-e-",
        "sora-",
        "babbage-",
        "davinci-",
        "text-davinci-",
        "text-curie-",
        "text-babbage-",
        "text-ada-",
        "code-davinci-",
    ]
    .iter()
    .any(|family| id.starts_with(family))
        || [
            "embedding",
            "moderation",
            "-image",
            "-realtime",
            "-audio",
            "-transcribe",
            "-tts",
            "-search",
            "-instruct",
        ]
        .iter()
        .any(|family| id.contains(family))
}

fn rows(list: &Value, backend: BackendId) -> Rows {
    let claude = backend == BackendId::ProviderCli(ProviderCliKind::ClaudeCode);
    let mut out = Vec::new();
    // Claude Code's rows listed under its `default` alias ("Default (recommended)" beside the model it resolves to).
    let mut aliases = Vec::new();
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
        let known = if backend == BackendId::DirectApi(DirectApiProvider::OpenAi) {
            if openai_non_chat(id) {
                continue;
            }
            super::models::known_openai_model(id)
        } else {
            None
        };
        let mut model = row(id, &provider, v, known.as_ref());
        // Claude Code runs a row by its resolved model; the name `claude --model` took before (`default`, `opus`)
        // still names it, so a chat or role saved on that name finds this row.
        if claude
            && let Some(value) = v["value"]
                .as_str()
                .map(str::trim)
                .filter(|value| !value.is_empty() && *value != id)
        {
            model.aliases.push(value.to_owned());
        }
        if backend == BackendId::Omp {
            if let Some(levels) = strings(&v["thinking"]["efforts"], "value") {
                model.reasoning_efforts = levels;
            }
            super::models::omp_picker_efforts(&mut model.reasoning_efforts);
            model.sub_provider = Some(provider);
        }
        if backend == BackendId::DirectApi(DirectApiProvider::OpenRouter) {
            model.sub_provider = id.split_once('/').map(|(p, _)| p.into());
        }
        let alias =
            claude && (v["value"] == "default" || super::models::is_alias_label(&model.name));
        // The row keeps the id `claude --model` takes (its resolved model, else its alias) and shows the model's
        // versioned name, never "Default (recommended)" or a bare family ("Opus") with the version left out.
        if claude
            && let Some(name) =
                super::models::claude_row_name(&model.name, id, v["description"].as_str())
        {
            model.name = name;
        }
        aliases.push(alias);
        out.push(model);
    }
    Ok(if claude {
        super::models::settle_alias_rows(out, &aliases)
    } else {
        out
    })
}

/// Whether Claude Code answered `initialize` from its built-in list (its server catalog unreachable): a row other than
/// its `default` alias is named by its Claude family alone ("Opus", the version only in `resolvedModel` and the
/// description; `models::is_bare_claude_family`). The server catalog names every model with its version ("Opus 5.5",
/// "Fable 5.1"); a custom model option's own name ("Work") says nothing either way.
fn claude_list_is_builtin(list: &Value) -> bool {
    list.as_array().is_some_and(|rows| {
        rows.iter().any(|v| {
            let name = ["displayName", "display_name", "name"]
                .iter()
                .find_map(|k| v[k].as_str())
                .unwrap_or_default();
            let ids: Vec<&str> = ["resolvedModel", "value"]
                .iter()
                .filter_map(|k| v[k].as_str())
                .collect();
            v["hidden"] != true
                && v["value"] != "default"
                && super::models::is_bare_claude_family(name, &ids, v["description"].as_str())
        })
    })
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
    let mut family_names = Vec::new();
    if let (Some(family), Some(thinking)) = (family, option("thought_level", "thinking_level")) {
        let mut levels = strings(&thinking["options"], "value").unwrap_or_default();
        levels.retain(|level| !level.is_empty() && level != "auto");
        let families = strings(&family["options"], "value").unwrap_or_default();
        family_names = family["options"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .filter_map(|o| {
                Some((
                    o["value"].as_str()?.to_owned(),
                    o["name"].as_str()?.to_owned(),
                ))
            })
            .collect();
        for model in &mut models {
            // agy lists concrete family-effort IDs alongside the family selector. A reported
            // level belongs to this concrete ID only if both selectors agree; those rows then
            // collapse into their family below.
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
    Ok(super::models::collapse_effort_variants(
        models,
        &family_names,
    ))
}

pub(super) async fn cli(
    binary: &Path,
    backend: BackendId,
    home: &Path,
    env: &BTreeMap<String, String>,
    windows: bool,
) -> Result<(Vec<Model>, bool), String> {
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
    let mut spec = CliCommandSpec::new(
        binary.into(),
        args.iter().map(|a| a.to_string()).collect(),
        windows,
    );
    if backend == BackendId::ProviderCli(ProviderCliKind::Antigravity) {
        crate::agent::backends::antigravity::pin_acp_profile(&mut spec, env);
    }
    let _policy = if backend == BackendId::Omp
        && let Some(dir) = env.get("OMP_AGENT_DIR")
    {
        super::omp_policy::apply(&mut spec, home, env, Path::new(dir)).await?
    } else {
        None
    };
    if backend == BackendId::ProviderCli(ProviderCliKind::ClaudeCode)
        && !env.contains_key("ANTHROPIC_API_KEY")
    {
        let dir = env
            .get("CLAUDE_CONFIG_DIR")
            .filter(|d| !d.is_empty())
            .map(Path::new);
        let user_data = crate::accounts::shared_registry().user_data().to_path_buf();
        let _ = crate::usage::active::claude_oauth::preflight_for_cli(dir, &user_data).await;
    }
    let mut cmd = build_tokio_command(&spec, Some(home), env, &["CLAUDECODE"]);
    cmd.stderr(Stdio::null());
    let spawned = match backend {
        BackendId::ProviderCli(kind) => {
            crate::agent::backends::detect::spawn_cli_child(&mut cmd, "model catalog", kind, binary)
        }
        _ => spawn_managed_child(&mut cmd, "model catalog"),
    };
    let (mut child, mut tree) = spawned.map_err(|_| "Could not start model catalog probe.")?;
    let stdin = child.stdin.take().ok_or(INVALID)?;
    let stdout = BufReader::new(child.stdout.take().ok_or(INVALID)?.take(LIMIT + 1));
    async fn exchange(
        backend: BackendId,
        mut stdin: tokio::process::ChildStdin,
        mut stdout: BufReader<tokio::io::Take<tokio::process::ChildStdout>>,
        child: &mut tokio::process::Child,
        cwd: &Path,
    ) -> Result<(Vec<Model>, bool), String> {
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
                .map(|models| (models, false))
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
                        return acp_models(result).map(|models| (models, false));
                    }
                    if !codex {
                        let list = &reply["response"]["response"]["models"];
                        let models = rows(list, backend)?;
                        // Claude Code can finish writing its server catalog after initialize.
                        // Give it EOF before terminating the job (an immediate kill on Windows).
                        drop(stdin);
                        let _ = tokio::time::timeout(
                            std::time::Duration::from_secs(3),
                            tokio::io::copy(&mut stdout, &mut tokio::io::sink()),
                        )
                        .await;
                        return Ok((models, claude_list_is_builtin(list)));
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
                            return Ok((out, false));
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The shape `agy acp` 1.5.22 answers `session/new` with: one row per effort beside the family and
    /// `thought_level` selectors, plus rows that are not efforts at all.
    #[test]
    fn antigravity_effort_rows_collapse_into_one_family_row_and_other_models_stay() {
        let row = |id: &str, name: &str| json!({"modelId": id, "name": name});
        let session = json!({
            "models": {"availableModels": [
                row("gemini-4-neon-high", "Gemini 4 Neon (High)"),
                row("gemini-4-neon-xhigh", "Gemini 4 Neon (XHigh)"),
                row("gemini-4-neon-medium", "Gemini 4 Neon (Medium)"),
                row("gemini-4-neon-low", "Gemini 4 Neon (Low)"),
                row("gemini-4-carbon-medium", "Gemini 4 Carbon (Medium)"),
                row("gemini-4-carbon-high", "Gemini 4 Carbon (High)"),
                row("gemini-4-carbon-low", "Gemini 4 Carbon (Low)"),
                row("gemini-pro-orchestrator-neon", "Orchestrator (Neon)"),
                row("gemini-pro-orchestrator", "Orchestrator (Carbon)"),
                row("gemini-3-flash", "Gemini 3 Flash"),
                row("gemini-3-pro", "Gemini 3 Pro"),
                row("o4-mini", "o4-mini"),
                row("claude-opus-4-6", "Claude Opus 4.6"),
                row("gemini-x-max", "Gemini X (Max)"),
                row("claude-opus-5-5-low", "Claude Opus 5.5 (Low)"),
                row("claude-opus-5-5-high", "Claude Opus 5.5 (High)"),
                row("claude-opus-5-5-medium", "Claude Opus 5.5 (Medium)"),
            ], "currentModelId": "gemini-4-neon-high"},
            "configOptions": [
                {"id": "model", "category": "model", "currentValue": "gemini-4-neon", "options": [
                    {"value": "gemini-4-neon", "name": "Gemini 4 Neon"},
                    {"value": "gemini-4-carbon", "name": "Gemini 4 Carbon"},
                    {"value": "gemini-pro-orchestrator-neon", "name": "Orchestrator (Neon)"},
                    {"value": "gemini-pro-orchestrator", "name": "Orchestrator (Carbon)"},
                    {"value": "gemini-x", "name": "Gemini X"},
                    {"value": "claude-opus-5-5", "name": "Claude Opus 5.5"},
                ]},
                {"id": "thought_level", "category": "thought_level", "currentValue": "high", "options": [
                    {"value": "low", "name": "Low"},
                    {"value": "medium", "name": "Medium"},
                    {"value": "high", "name": "High"},
                    {"value": "xhigh", "name": "Extra"},
                ]},
            ],
        });
        let models = acp_models(&session).unwrap();
        let listed: Vec<(&str, &str, Vec<&str>, bool)> = models
            .iter()
            .map(|m| {
                (
                    m.id.as_str(),
                    m.name.as_str(),
                    m.reasoning_efforts.iter().map(String::as_str).collect(),
                    m.reasoning,
                )
            })
            .collect();
        assert_eq!(
            listed,
            [
                (
                    "gemini-4-neon",
                    "Gemini 4 Neon",
                    vec!["low", "medium", "high", "xhigh"],
                    true
                ),
                (
                    "gemini-4-carbon",
                    "Gemini 4 Carbon",
                    vec!["low", "medium", "high"],
                    true
                ),
                (
                    "gemini-pro-orchestrator-neon",
                    "Orchestrator (Neon)",
                    vec![],
                    false
                ),
                (
                    "gemini-pro-orchestrator",
                    "Orchestrator (Carbon)",
                    vec![],
                    false
                ),
                ("gemini-3-flash", "Gemini 3 Flash", vec![], false),
                ("gemini-3-pro", "Gemini 3 Pro", vec![], false),
                ("o4-mini", "o4-mini", vec![], false),
                ("claude-opus-4-6", "Claude Opus 4.6", vec![], false),
                // `max` is not one of agy's thought levels, so this is a model of its own.
                ("gemini-x-max", "Gemini X (Max)", vec![], false),
                (
                    "claude-opus-5-5",
                    "Claude Opus 5.5",
                    vec!["low", "medium", "high"],
                    true
                ),
            ]
        );
        // The family id is the wire id: no listed row still names an effort row.
        assert!(
            super::super::models::effort_variant_of(&models, "gemini-4-neon").is_none(),
            "a listed family is never read as a variant"
        );
    }

    /// Claude Code 2.1's `initialize` lists its `default` alias ("Default (recommended)") beside the model it resolves
    /// to (`opus`, "Opus 5.5"): the model is listed once, under its own name.
    #[test]
    fn claude_default_alias_never_names_the_model_it_resolves_to() {
        let backend = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);
        let efforts = json!(["low", "medium", "high", "xhigh", "max"]);
        let list = json!([
            {"value": "default", "resolvedModel": "claude-opus-5-5", "displayName": "Default (recommended)",
             "description": "Opus 5.5 · Best for everyday, complex tasks", "supportsEffort": true,
             "supportedEffortLevels": efforts, "supportsFastMode": true},
            {"value": "opus", "resolvedModel": "claude-opus-5-5", "displayName": "Opus 5.5",
             "description": "For complex work and everyday tasks", "supportsEffort": true,
             "supportedEffortLevels": efforts, "supportsFastMode": true},
            {"value": "sonnet", "resolvedModel": "claude-sonnet-5-5", "displayName": "Sonnet 5.5",
             "description": "Most efficient for simpler tasks", "supportedEffortLevels": efforts},
        ]);
        let models = rows(&list, backend).unwrap();
        let listed: Vec<(&str, &str)> = models
            .iter()
            .map(|m| (m.id.as_str(), m.name.as_str()))
            .collect();
        assert_eq!(
            listed,
            [
                ("claude-opus-5-5", "Opus 5.5"),
                ("claude-sonnet-5-5", "Sonnet 5.5")
            ]
        );
        assert_eq!(models[0].reasoning_efforts.len(), 5);
        assert_eq!(models[0].service_tiers, Some(vec!["fast".to_owned()]));
        // The names `claude --model` took before still name the rows: a chat saved on `default` keeps Opus.
        assert!(models[0].answers_to("default") && models[0].answers_to("opus"));
        assert!(models[1].answers_to("sonnet") && !models[1].answers_to("default"));
        // The same with the flagship listed second: its row, wherever it sits, answers to `default`.
        let later = rows(
            &json!([
                {"value": "sonnet", "resolvedModel": "claude-sonnet-5-5", "displayName": "Sonnet 5.5"},
                {"value": "default", "resolvedModel": "claude-opus-5-5", "displayName": "Default (recommended)",
                 "description": "Opus 5.5 · Best"},
                {"value": "opus", "resolvedModel": "claude-opus-5-5", "displayName": "Opus 5.5"},
            ]),
            backend,
        )
        .unwrap();
        let ids: Vec<_> = later.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["claude-sonnet-5-5", "claude-opus-5-5"]);
        assert!(later[1].answers_to("default"));
        assert!(!later[0].answers_to("default"));
        assert_eq!(later[1].aliases, ["opus", "default"]);
    }

    /// Claude Code 2.1.336's `initialize` when its server catalog fetch fails (`*-cc.headless-failed.json`): its
    /// built-in list names each alias row by family alone ("Opus") and keeps the version in `resolvedModel` and the
    /// description. Momo v0.7.4 showed those bare names; every row shows its versioned name, the `default` alias
    /// and `opus` (both `claude-opus-5-5`) are one row, and each value a chat may have saved still names its row.
    #[test]
    fn claude_builtin_family_rows_show_their_versions() {
        let backend = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);
        let list = json!([
            {"value": "default", "resolvedModel": "claude-opus-5-5", "displayName": "Default (recommended)",
             "description": "Use the default model (currently Opus 5.5) · $4/$20 per Mtok", "supportsEffort": true,
             "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"], "supportsFastMode": true},
            {"value": "opus", "resolvedModel": "claude-opus-5-5", "displayName": "Opus",
             "description": "Opus 5.5 · Best for everyday, complex tasks · $4/$20 per Mtok", "supportsEffort": true,
             "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"], "supportsFastMode": true},
            {"value": "claude-fable-5-2[1m]", "resolvedModel": "claude-fable-5-2", "displayName": "Fable",
             "description": "Fable 5.2 · Most capable for your hardest and longest-running tasks",
             "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"]},
            {"value": "sonnet", "resolvedModel": "claude-sonnet-5-5", "displayName": "Sonnet",
             "description": "Sonnet 5.5 · Efficient for routine tasks · $2/$10 per Mtok"},
            {"value": "haiku", "resolvedModel": "claude-haiku-5-5", "displayName": "Haiku",
             "description": "Haiku 5.5 · Fastest for quick answers · $0.10/$0.50 per Mtok"},
        ]);
        let models = rows(&list, backend).unwrap();
        let listed: Vec<(&str, &str)> = models
            .iter()
            .map(|m| (m.id.as_str(), m.name.as_str()))
            .collect();
        assert_eq!(
            listed,
            [
                ("claude-opus-5-5", "Opus 5.5"),
                ("claude-fable-5-2", "Fable 5.2"),
                ("claude-sonnet-5-5", "Sonnet 5.5"),
                ("claude-haiku-5-5", "Haiku 5.5"),
            ]
        );
        assert!(models[0].answers_to("default") && models[0].answers_to("opus"));
        assert!(models[1].answers_to("claude-fable-5-2[1m]"));
        // The same rows from a CLI that reports no resolved id: the description names the version.
        let unresolved: Vec<Value> = list
            .as_array()
            .unwrap()
            .iter()
            .map(|row| {
                let mut row = row.clone();
                row.as_object_mut().unwrap().remove("resolvedModel");
                row
            })
            .collect();
        let names: Vec<String> = rows(&Value::Array(unresolved), backend)
            .unwrap()
            .into_iter()
            .map(|m| m.name)
            .collect();
        assert_eq!(names, ["Opus 5.5", "Fable 5.2", "Sonnet 5.5", "Haiku 5.5"]);
    }

    /// Claude Code 2.1.336's `initialize` with its server catalog: the aliases resolve to the newest models and the
    /// older versions follow as `overflow` rows. Each model is one row under its versioned name; no two versions of a
    /// family merge, and no row reads "Default (recommended)" or a bare family.
    #[test]
    fn claude_server_catalog_lists_every_version_once() {
        let backend = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);
        let row = |value: &str, resolved: &str, name: &str, description: &str| {
            json!({"value": value, "resolvedModel": resolved, "displayName": name, "description": description,
                "supportsEffort": true, "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"]})
        };
        let overflow = |id: &str, name: &str| {
            let mut v = row(id, id, name, "Best for everyday, complex tasks");
            v["overflow"] = json!(true);
            v
        };
        let list = json!([
            row(
                "default",
                "claude-opus-5-5",
                "Default (recommended)",
                "Opus 5.5 · Best for everyday, complex tasks"
            ),
            row(
                "opus",
                "claude-opus-5-5",
                "Opus 5.5",
                "For complex work and everyday tasks"
            ),
            row(
                "fable",
                "claude-fable-5-2",
                "Fable 5.2",
                "For your toughest challenges"
            ),
            row(
                "sonnet",
                "claude-sonnet-5-5",
                "Sonnet 5.5",
                "Most efficient for simpler tasks"
            ),
            row(
                "haiku",
                "claude-haiku-5-5",
                "Haiku 5.5",
                "Fastest for quick answers"
            ),
            overflow("claude-fable-5-1", "Fable 5.1"),
            overflow("claude-haiku-4-5-20251001", "Haiku 4.5"),
            overflow("claude-sonnet-5", "Sonnet 5"),
            overflow("claude-opus-5", "Opus 5"),
        ]);
        let names: Vec<String> = rows(&list, backend)
            .unwrap()
            .into_iter()
            .map(|m| m.name)
            .collect();
        assert_eq!(
            names,
            [
                "Opus 5.5",
                "Fable 5.2",
                "Sonnet 5.5",
                "Haiku 5.5",
                "Fable 5.1",
                "Haiku 4.5",
                "Sonnet 5",
                "Opus 5"
            ]
        );
    }

    /// Claude Code's built-in list is told from its server catalog: only the built-in one names a row by family alone.
    #[test]
    fn claude_builtin_list_is_told_from_the_server_catalog() {
        let builtin = json!([
            {"value": "default", "resolvedModel": "claude-opus-5-5", "displayName": "Default (recommended)"},
            {"value": "opus", "resolvedModel": "claude-opus-5-5", "displayName": "Opus"},
        ]);
        let server = json!([
            {"value": "default", "resolvedModel": "claude-opus-5-5", "displayName": "Default (recommended)"},
            {"value": "opus", "resolvedModel": "claude-opus-5-5", "displayName": "Opus 5.5"},
            {"value": "claude-haiku-4-5-20251001", "displayName": "Haiku 4.5", "overflow": true},
        ]);
        assert!(claude_list_is_builtin(&builtin));
        assert!(!claude_list_is_builtin(&server));
    }

    /// A custom model option's name ("Work", `ANTHROPIC_CUSTOM_MODEL_OPTION_NAME`) beside a server catalog's versioned
    /// rows is not the built-in list: only a Claude family named alone is, stored or live.
    #[test]
    fn a_custom_model_name_is_not_the_builtin_list() {
        let server = json!([
            {"value": "default", "resolvedModel": "claude-opus-5-5", "displayName": "Default (recommended)",
             "description": "Opus 5.5 · Best"},
            {"value": "opus", "resolvedModel": "claude-opus-5-5", "displayName": "Opus 5.5"},
            {"value": "my-custom-id", "displayName": "Work", "description": "Custom model"},
            {"value": "my-custom-id-2", "resolvedModel": "my-custom-id-2", "displayName": "Work · fast"},
            // A number later in its description is no version of "Work".
            {"value": "my-custom-id-3", "displayName": "Work", "description": "Work with 1M context · Internal"},
        ]);
        assert!(!claude_list_is_builtin(&server));
        let stored = rows(&server, BackendId::ProviderCli(ProviderCliKind::ClaudeCode)).unwrap();
        // The custom rows keep their own names.
        assert_eq!(stored.iter().filter(|m| m.name == "Work").count(), 2);
        assert!(!super::super::models::stored_claude_catalog_is_builtin(
            &stored, None
        ));
        // The built-in list is still told, live and stored, with or without resolved ids.
        let builtin = json!([
            {"value": "opus", "displayName": "Opus", "description": "Opus 5.5 · Best"},
            {"value": "my-custom-id", "displayName": "Work"},
        ]);
        assert!(claude_list_is_builtin(&builtin));
        let mut v074 = stored.clone();
        v074[0].name = "Opus".into();
        assert!(super::super::models::stored_claude_catalog_is_builtin(
            &v074, None
        ));
    }

    /// A stale catalog copy that still maps `opus` to Opus 5 never makes the live "Opus 5.5" row (an older CLI's
    /// `opus`, no resolved id) run Opus 5: that row keeps running `opus` and Opus 5 is a row of its own.
    #[test]
    fn a_stale_copy_alias_target_never_moves_a_live_row_to_another_version() {
        let backend = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);
        let live = rows(
            &json!([{"value": "opus", "displayName": "Opus", "description": "Opus 5.5 · Best for everyday"}]),
            backend,
        )
        .unwrap();
        let completed = super::super::models::complete_claude_catalog(
            live,
            &super::super::models::ClaudeCatalogCopy {
                fetched_at: 1,
                stale_at: None,
                models: vec![Model {
                    id: "claude-opus-5".into(),
                    name: "Opus 5".into(),
                    provider: "anthropic".into(),
                    sub_provider: None,
                    reasoning: true,
                    reasoning_efforts: vec![],
                    context_window: None,
                    service_tiers: None,
                    speed_modes: vec![],
                    aliases: vec![],
                }],
                alias_targets: vec![("opus".into(), "claude-opus-5".into())],
            },
        );
        let listed: Vec<(&str, &str)> = completed
            .iter()
            .map(|m| (m.id.as_str(), m.name.as_str()))
            .collect();
        assert_eq!(listed, [("opus", "Opus 5.5"), ("claude-opus-5", "Opus 5")]);
        assert!(!completed[1].answers_to("opus"));
    }

    /// Two concrete ids of one version (the `default` alias resolving to `claude-haiku-4-5`, a dated snapshot
    /// `claude-haiku-4-5-20251001`) both read "Haiku 4.5" and both stay: a name never merges two runnable ids.
    #[test]
    fn claude_rows_of_two_concrete_ids_never_merge_by_name() {
        let backend = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);
        let models = rows(
            &json!([
                {"value": "default", "resolvedModel": "claude-haiku-4-5", "displayName": "Default (recommended)",
                 "description": "Haiku 4.5 · Fastest"},
                {"value": "claude-haiku-4-5-20251001", "resolvedModel": "claude-haiku-4-5-20251001",
                 "displayName": "Haiku 4.5"},
            ]),
            backend,
        )
        .unwrap();
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["claude-haiku-4-5", "claude-haiku-4-5-20251001"]);
        assert!(models[0].answers_to("default"));
        assert!(!models[1].answers_to("default"));
    }

    /// The `default` alias folded into its model's row hands over what only it reported: Fast and the effort levels.
    #[test]
    fn a_folded_claude_alias_keeps_the_capabilities_it_reported() {
        let backend = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);
        let models = rows(
            &json!([
                {"value": "default", "resolvedModel": "claude-opus-5-5", "displayName": "Default (recommended)",
                 "description": "Opus 5.5 · Best", "supportsFastMode": true,
                 "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"]},
                {"value": "opus", "resolvedModel": "claude-opus-5-5", "displayName": "Opus 5.5"},
                // Two rows of one id: the second's report fills what the first left out.
                {"value": "sonnet", "resolvedModel": "claude-sonnet-5-5", "displayName": "Sonnet 5.5"},
                {"value": "claude-sonnet-5-5", "resolvedModel": "claude-sonnet-5-5", "displayName": "Sonnet 5.5",
                 "supportedEffortLevels": ["low", "high"], "supportsFastMode": false},
            ]),
            backend,
        )
        .unwrap();
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].name, "Opus 5.5");
        assert_eq!(models[0].service_tiers, Some(vec!["fast".to_owned()]));
        assert_eq!(models[0].reasoning_efforts.len(), 5);
        assert!(
            models[0].reasoning && models[0].answers_to("default") && models[0].answers_to("opus")
        );
        assert_eq!(models[1].reasoning_efforts, ["low", "high"]);
        assert_eq!(
            models[1].service_tiers,
            Some(vec![]),
            "an explicit no-Fast stays no"
        );
        assert!(models[1].answers_to("sonnet"));
    }

    /// An older Claude Code that reports no `resolvedModel` lists Opus 5.5 as `opus`; the catalog copy names it
    /// `claude-opus-5-5` (its `opus` alias target). Completed, that is one row under the canonical id that still
    /// answers to `opus`, not a second Opus 5.5.
    #[test]
    fn an_unresolved_claude_alias_row_is_the_copy_model_it_stands_for() {
        let backend = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);
        let list = json!([
            {"value": "opus", "displayName": "Opus", "description": "Opus 5.5 · Best for everyday, complex tasks"},
            {"value": "sonnet", "displayName": "Sonnet", "description": "Sonnet 5.5 · Efficient"},
        ]);
        assert!(claude_list_is_builtin(&list));
        let live = rows(&list, backend).unwrap();
        let copy = |id: &str, name: &str| Model {
            id: id.into(),
            name: name.into(),
            provider: "anthropic".into(),
            sub_provider: None,
            reasoning: false,
            reasoning_efforts: vec![],
            context_window: Some(1_000_000),
            service_tiers: None,
            speed_modes: vec![],
            aliases: vec![],
        };
        let completed = super::super::models::complete_claude_catalog(
            live,
            &super::super::models::ClaudeCatalogCopy {
                fetched_at: 1,
                stale_at: None,
                models: vec![
                    copy("claude-opus-5-5", "Opus 5.5"),
                    copy("claude-sonnet-5-5", "Sonnet 5.5"),
                    copy("claude-opus-5", "Opus 5"),
                ],
                alias_targets: vec![("opus".into(), "claude-opus-5-5".into())],
            },
        );
        let listed: Vec<(&str, &str)> = completed
            .iter()
            .map(|m| (m.id.as_str(), m.name.as_str()))
            .collect();
        assert_eq!(
            listed,
            [
                ("claude-opus-5-5", "Opus 5.5"),
                ("claude-sonnet-5-5", "Sonnet 5.5"),
                ("claude-opus-5", "Opus 5")
            ]
        );
        assert!(completed[0].answers_to("opus") && completed[1].answers_to("sonnet"));
    }

    /// A catalog whose flagship is listed only under the alias shows the model's name and keeps an id `claude
    /// --model` runs: the resolved model, else `default` itself (an older CLI that reports no `resolvedModel`).
    #[test]
    fn claude_default_alias_alone_shows_its_model_and_keeps_a_runnable_id() {
        let backend = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);
        let resolved = rows(
            &json!([{"value": "default", "resolvedModel": "claude-opus-5-5",
                "displayName": "Default (recommended)", "description": "Opus 5.5 · Most capable for complex work"}]),
            backend,
        )
        .unwrap();
        assert_eq!(
            (resolved[0].id.as_str(), resolved[0].name.as_str()),
            ("claude-opus-5-5", "Opus 5.5")
        );
        let unresolved = rows(
            &json!([
                {"value": "default", "displayName": "Default (recommended)",
                    "description": "Opus 5.5 · Most capable for complex work"},
                {"value": "sonnet", "displayName": "Sonnet 5.5", "description": "Efficient"},
            ]),
            backend,
        )
        .unwrap();
        let listed: Vec<(&str, &str)> = unresolved
            .iter()
            .map(|m| (m.id.as_str(), m.name.as_str()))
            .collect();
        assert_eq!(listed, [("default", "Opus 5.5"), ("sonnet", "Sonnet 5.5")]);
        // With no description to read, the resolved id names it.
        let bare = rows(
            &json!([{"value": "default", "resolvedModel": "claude-fable-5-2", "displayName": "Default"}]),
            backend,
        )
        .unwrap();
        assert_eq!(bare[0].name, "Fable 5.2");
        // The same alias and model under a CLI without resolved ids: listed once, as the model's own row.
        let named_twice = rows(
            &json!([
                {"value": "default", "displayName": "Default (recommended)", "description": "Opus 5.5 · Best"},
                {"value": "opus", "displayName": "Opus 5.5", "description": "For complex work"},
            ]),
            backend,
        )
        .unwrap();
        assert_eq!(named_twice.len(), 1);
        assert_eq!(named_twice[0].id, "opus");
        // A chat saved on `default` still names this row.
        assert_eq!(named_twice[0].aliases, ["default"]);
        assert!(named_twice[0].answers_to("default"));
        // The default model listed after another keeps the catalog's order and still answers to `default`.
        let later = rows(
            &json!([
                {"value": "sonnet", "displayName": "Sonnet 5.5", "description": "Everyday"},
                {"value": "default", "displayName": "Default (recommended)", "description": "Opus 5.5 · Best"},
                {"value": "opus", "displayName": "Opus 5.5", "description": "For complex work"},
            ]),
            backend,
        )
        .unwrap();
        let ids: Vec<_> = later.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["sonnet", "opus"]);
        assert!(later[1].answers_to("default"));
        assert!(!later[0].answers_to("default"));
    }

    #[test]
    fn catalog_openai_only_lists_chat_models_and_preserves_known_metadata() {
        let ids = [
            "text-embedding-3-large",
            "tts-1-hd",
            "whisper-1",
            "dall-e-3",
            "omni-moderation-latest",
            "gpt-image-1",
            "chatgpt-image-latest",
            "gpt-4o-realtime-preview",
            "gpt-audio",
            "gpt-4o-transcribe",
            "gpt-4o-mini-tts",
            "babbage-002",
            "davinci-002",
            "sora-2",
            "gpt-4o-search-preview",
            "gpt-5.4",
            "ft:babbage-002:org:chat",
            "o3",
            "ft:gpt-4.1:org:audio-chat",
            "future-chat-model",
        ];
        let list: Vec<_> = ids
            .iter()
            .map(|id| json!({"id":id,"object":"model","owned_by":"system"}))
            .collect();
        let backend = BackendId::DirectApi(DirectApiProvider::OpenAi);
        let models = rows(&json!(list), backend).unwrap();
        assert_eq!(
            models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            [
                "gpt-5.4",
                "o3",
                "ft:gpt-4.1:org:audio-chat",
                "future-chat-model"
            ]
        );
        let seed = super::super::models::curated_models_for(backend).remove(0);
        assert_eq!(models[0], seed);
        assert_eq!(models[0].context_window, Some(272_000));
        assert!(models[0].reasoning);
        assert_eq!(models[1].context_window, Some(200_000));
        assert!(models[1].reasoning);
        assert_eq!(models[3].context_window, None);
        let reported = rows(&json!([{"id":"gpt-5.4","display_name":"Current","context_window":1234,"reasoning":false,"service_tiers":[]}]), backend).unwrap();
        assert!(!reported[0].reasoning);
        assert_eq!(reported[0].name, "Current");
        assert_eq!(reported[0].context_window, Some(1234));
        assert_eq!(reported[0].service_tiers, Some(vec![]));
    }
}
