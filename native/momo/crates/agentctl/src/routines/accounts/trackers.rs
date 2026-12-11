//! This computer's Linear and Jira connections (Agents › GitHub's source bar; contract `src/shared/trackers.ts`): the
//! accounts in `<userData>/trackers.json` (no secret in it), each token in the vault (`tracker-<id>`). The requests run
//! in `momo_base::trackers`, which gets each account's ready `authorization` header per request and keeps nothing of
//! it.
//!
//! A list or detail read again within 60 s, and a team's states within 10 minutes, are answered from memory, and a read
//! already under way for the same key is joined (Orca `linear-cache.ts:20-45`, `jira-read-coordination.ts`): one place
//! for every window and a paired phone. Nothing reads on a timer.
//!
//! - `trackers:command`: `state`, `select`, `list`, `detail`, `states`, `setState`, `comment`.
//! - `trackers:accounts`: `connect {draft}`, `remove {id}`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::OnceCell;

use super::{Secrets, Store, lock, read_json};
use crate::relock::Relock;
use crate::server::Fault;

const FILE: &str = "trackers.json";
const PROVIDERS: [&str; 2] = ["linear", "jira"];
const PRESETS: [&str; 5] = ["assigned", "created", "open", "all", "done"];
/// How long a list or an item is answered from memory, and a team's states.
const READ_FRESH: Duration = Duration::from_secs(60);
const STATES_FRESH: Duration = Duration::from_secs(600);
/// The request's own bound is 30 s per exchange; a list may page for 20 s more.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(90);
const LIST_LIMIT: usize = 50;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stored {
    id: String,
    provider: String,
    label: String,
    viewer: Value,
    site_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    auth_type: Option<String>,
    /// Jira Cloud's gateway, when REST goes through it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    api_base_url: Option<String>,
    /// Jira: the sign-in's email (Basic with the token); none for a PAT (Bearer).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    email: Option<String>,
}

#[derive(Clone, Debug)]
struct File {
    accounts: Vec<Stored>,
    /// Per provider: an account's id, `"all"`, or null.
    selected: Map<String, Value>,
}

type Read = Arc<OnceCell<Result<Value, Fault>>>;

/// What one `<userData>` remembers this run: the accounts the service refused, and the reads kept or under way.
#[derive(Default)]
struct Memory {
    refused: HashSet<String>,
    cache: HashMap<String, (Instant, Read)>,
}

static MEMORY: LazyLock<Mutex<HashMap<PathBuf, Memory>>> = LazyLock::new(Mutex::default);

fn with_memory<T>(user_data: &Path, act: impl FnOnce(&mut Memory) -> T) -> T {
    let mut memory = MEMORY.relock();
    act(memory.entry(user_data.to_owned()).or_default())
}

fn failed(message: impl Into<String>) -> Fault {
    Fault::new("tracker_failed", message).marked()
}

fn invalid(message: impl Into<String>) -> Fault {
    Fault::new("invalid_params", message)
}

/// A request's failure as the page tells it apart: a `tracker_*` code marked in the message, anything else as it came.
fn coded(fault: Fault) -> Fault {
    if fault.code.starts_with("tracker_") {
        fault.marked()
    } else {
        fault
    }
}

fn load(user_data: &Path) -> File {
    let parsed = read_json(user_data, FILE);
    let accounts: Vec<Stored> = parsed
        .get("accounts")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| serde_json::from_value::<Stored>(item.clone()).ok())
                .filter(|item| {
                    PROVIDERS.contains(&item.provider.as_str())
                        && item.viewer.get("id").is_some_and(Value::is_string)
                })
                .collect()
        })
        .unwrap_or_default();
    let mut selected = Map::new();
    for provider in PROVIDERS {
        let value = parsed
            .get("selected")
            .and_then(|selected| selected.get(provider));
        let kept = value.and_then(Value::as_str).filter(|value| {
            *value == "all"
                || accounts
                    .iter()
                    .any(|account| account.id == *value && account.provider == provider)
        });
        selected.insert(
            provider.into(),
            match kept {
                Some(value) => value.into(),
                None => first_of(&accounts, provider),
            },
        );
    }
    File { accounts, selected }
}

fn first_of(accounts: &[Stored], provider: &str) -> Value {
    accounts
        .iter()
        .find(|account| account.provider == provider)
        .map_or(Value::Null, |account| account.id.clone().into())
}

fn write(user_data: &Path, file: &File) -> Result<(), Fault> {
    super::write_json(
        user_data,
        FILE,
        &json!({ "version": 1, "accounts": file.accounts, "selected": file.selected }),
    )
}

fn secrets(user_data: &Path) -> Secrets {
    Secrets::new(user_data, Store::Trackers)
}

fn needs_reconnect(user_data: &Path, secrets: &Secrets, id: &str) -> bool {
    with_memory(user_data, |memory| memory.refused.contains(id))
        || !secrets.has(id)
        || secrets.needs_reentry(id)
}

/// `TrackersState`.
fn state(user_data: &Path, file: &File) -> Value {
    let secrets = secrets(user_data);
    let accounts: Vec<Value> = file
        .accounts
        .iter()
        .map(|account| {
            let mut value = json!({
                "id": account.id,
                "provider": account.provider,
                "label": account.label,
                "viewer": account.viewer,
                "siteUrl": account.site_url,
            });
            if let Some(auth_type) = &account.auth_type {
                value["authType"] = auth_type.clone().into();
            }
            if account.api_base_url.is_some() {
                value["gateway"] = true.into();
            }
            value["needsReconnect"] = needs_reconnect(user_data, &secrets, &account.id).into();
            value
        })
        .collect();
    json!({ "accounts": accounts, "selected": file.selected })
}

/// A Jira site address as Orca normalizes it (`site-identity.ts:4-16`): https by default, no credentials, no query.
pub(super) fn normalize_jira_site(input: &str) -> Result<String, Fault> {
    let refused = || invalid("Enter an HTTP or HTTPS Jira site address without credentials");
    let trimmed = input.trim();
    let schemed = trimmed.split_once("://").is_some_and(|(scheme, _)| {
        let mut chars = scheme.chars();
        chars.next().is_some_and(|c| c.is_ascii_alphabetic())
            && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
    });
    let text = if schemed {
        trimmed.to_owned()
    } else {
        format!("https://{trimmed}")
    };
    let mut url = url::Url::parse(&text).map_err(|_| refused())?;
    if !matches!(url.scheme(), "https" | "http")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(refused());
    }
    let path = url.path().trim_end_matches('/').to_owned();
    url.set_path(&path);
    url.set_query(None);
    url.set_fragment(None);
    let text = url.to_string();
    Ok(text.strip_suffix('/').unwrap_or(&text).to_owned())
}

/// Atlassian-hosted sites are always Cloud (`site-identity.ts:18-27`).
pub(super) fn jira_auth_type(site_url: &str, requested: &str) -> &'static str {
    if requested != "server" {
        return "cloud";
    }
    let host = url::Url::parse(site_url)
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned))
        .unwrap_or_default();
    if host.ends_with(".atlassian.net") || host.ends_with(".jira.com") {
        "cloud"
    } else {
        "server"
    }
}

fn jira_authorization(email: Option<&str>, token: &str) -> String {
    match email.filter(|email| !email.is_empty()) {
        Some(email) => format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode(format!("{email}:{token}"))
        ),
        None => format!("Bearer {token}"),
    }
}

/// A stable id from what identifies an account; another login on the same site is another account.
pub(super) fn account_id(provider: &str, parts: &[&str]) -> String {
    let digest = Sha256::digest(parts.join("\n").as_bytes());
    let encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest);
    format!("{provider}-{}", &encoded[..24])
}

/// The account as a request gets it, with its `authorization`; never part of state, an event or a log.
fn wire(user_data: &Path, account: &Stored) -> Result<Value, Fault> {
    let token = secrets(user_data).read(&account.id).map_err(|_| {
        Fault::new(
            "tracker_auth",
            format!("{}: connect it again", account.label),
        )
        .marked()
    })?;
    let authorization = if account.provider == "linear" {
        token
    } else {
        jira_authorization(account.email.as_deref(), &token)
    };
    Ok(json!({
        "id": account.id,
        "label": account.label,
        "base": account.api_base_url.as_deref().unwrap_or(&account.site_url),
        "siteUrl": account.site_url,
        "server": account.auth_type.as_deref() == Some("server"),
        "authorization": authorization,
    }))
}

fn account<'a>(file: &'a File, id: &str) -> Result<&'a Stored, Fault> {
    file.accounts
        .iter()
        .find(|account| account.id == id)
        .ok_or_else(|| failed("That account is no longer connected"))
}

/// A Linear account as a bot's Linear connector reads and answers through it (the routines' `linear` ask, a reply's
/// credential): never part of state, an event or a log.
pub(super) fn linear_account(user_data: &Path, id: &str) -> Result<Value, Fault> {
    let file = load(user_data);
    let account = account(&file, id)?;
    if account.provider != "linear" {
        return Err(failed("That account is not a Linear one"));
    }
    wire(user_data, account)
}

/// One request; a refusal of the one account it names is remembered (`needsReconnect`).
async fn send(user_data: &Path, mut params: Value, accounts: &[&str]) -> Result<Value, Fault> {
    params["proxyPref"] = super::proxy_pref(user_data);
    let outcome = tokio::time::timeout(REQUEST_TIMEOUT, crate::trackers::request(&params))
        .await
        .unwrap_or_else(|_| Err(Fault::new("tracker_network", "The service took too long")));
    outcome.map_err(|fault| {
        if fault.code == "tracker_auth"
            && let [id] = accounts
        {
            with_memory(user_data, |memory| memory.refused.insert((*id).to_owned()));
        }
        coded(fault)
    })
}

/// Answers `key` from a read under way or one younger than `fresh`; a failed read is not kept.
async fn cached<F>(
    user_data: &Path,
    key: String,
    fresh: Duration,
    again: bool,
    read: F,
) -> Result<Value, Fault>
where
    F: Future<Output = Result<Value, Fault>>,
{
    let cell = with_memory(user_data, |memory| {
        let now = Instant::now();
        match memory.cache.get(&key) {
            Some((at, cell)) if !again && now.duration_since(*at) < fresh => Arc::clone(cell),
            _ => {
                let cell: Read = Arc::default();
                memory.cache.insert(key.clone(), (now, Arc::clone(&cell)));
                cell
            }
        }
    });
    let outcome = cell.get_or_init(|| read).await.clone();
    if outcome.is_err() {
        with_memory(user_data, |memory| {
            if memory
                .cache
                .get(&key)
                .is_some_and(|(_, kept)| Arc::ptr_eq(kept, &cell))
            {
                memory.cache.remove(&key);
            }
        });
    }
    outcome
}

fn clear_cache(user_data: &Path) {
    with_memory(user_data, |memory| memory.cache.clear());
}

fn account_ref(value: &str) -> bool {
    let Some((provider, rest)) = value.split_once('-') else {
        return false;
    };
    PROVIDERS.contains(&provider)
        && rest.len() == 24
        && rest
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

/// A Linear issue id or a Jira key: safe in a REST path.
fn item_id(value: &str) -> bool {
    let mut bytes = value.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_alphanumeric())
        && value.len() <= 64
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn state_id(value: &str) -> bool {
    (1..=64).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

/// What a window or a paired page sent, checked (an id lands in a REST path).
fn field<'a>(
    request: &'a Value,
    key: &str,
    valid: impl Fn(&str) -> bool,
) -> Result<&'a str, Fault> {
    request[key]
        .as_str()
        .filter(|value| valid(value))
        .ok_or_else(|| invalid(format!("Invalid trackers request: {key}")))
}

fn fresh(request: &Value) -> Result<bool, Fault> {
    match &request["fresh"] {
        Value::Null => Ok(false),
        Value::Bool(fresh) => Ok(*fresh),
        _ => Err(invalid("Invalid trackers request: fresh")),
    }
}

/// `trackers:command`'s request.
pub async fn command(user_data: &Path, request: &Value) -> Result<Value, Fault> {
    let action = request["action"].as_str().unwrap_or_default();
    match action {
        "state" => Ok(state(user_data, &load(user_data))),
        "select" => {
            let provider = field(request, "provider", |p| PROVIDERS.contains(&p))?;
            let selected = field(request, "selected", |s| s == "all" || account_ref(s))?;
            let _guard = lock();
            let mut file = load(user_data);
            let valid = selected == "all"
                || file
                    .accounts
                    .iter()
                    .any(|account| account.id == selected && account.provider == provider);
            if valid {
                file.selected.insert(provider.into(), selected.into());
                write(user_data, &file)?;
            }
            Ok(state(user_data, &file))
        }
        "list" => {
            let provider = field(request, "provider", |p| PROVIDERS.contains(&p))?;
            let chosen = field(request, "account", |a| a == "all" || account_ref(a))?;
            let preset = field(request, "preset", |p| PRESETS.contains(&p))?;
            let search = match &request["search"] {
                Value::Null => None,
                Value::String(search) if search.encode_utf16().count() <= 256 => {
                    Some(search.trim())
                }
                _ => return Err(invalid("Invalid trackers request: search")),
            };
            let again = fresh(request)?;
            let file = load(user_data);
            let kept = secrets(user_data);
            let accounts: Vec<&Stored> = file
                .accounts
                .iter()
                .filter(|account| {
                    account.provider == provider
                        && if chosen == "all" {
                            !needs_reconnect(user_data, &kept, &account.id)
                        } else {
                            account.id == chosen
                        }
                })
                .collect();
            if accounts.is_empty() {
                return Ok(json!({ "items": [], "hasMore": false, "errors": [] }));
            }
            let key =
                json!(["list", provider, chosen, preset, search.unwrap_or_default()]).to_string();
            let wired = accounts
                .iter()
                .map(|account| wire(user_data, account))
                .collect::<Result<Vec<_>, _>>()?;
            let mut params = json!({
                "op": "list",
                "provider": provider,
                "accounts": wired,
                "preset": preset,
                "limit": LIST_LIMIT,
            });
            if let Some(search) = search.filter(|search| !search.is_empty()) {
                params["search"] = search.chars().take(256).collect::<String>().into();
            }
            let ids: Vec<&str> = accounts.iter().map(|account| account.id.as_str()).collect();
            let list = cached(
                user_data,
                key,
                READ_FRESH,
                again,
                send(user_data, params, &ids),
            )
            .await?;
            if let Some(errors) = list["errors"].as_array() {
                for error in errors {
                    if error["type"] == "auth"
                        && let Some(id) = error["accountId"].as_str()
                    {
                        with_memory(user_data, |memory| memory.refused.insert(id.to_owned()));
                    }
                }
            }
            Ok(list)
        }
        "detail" | "states" => {
            let id = field(request, "accountId", account_ref)?;
            let item = field(request, "id", item_id)?;
            let (again, fresh_for) = if action == "detail" {
                (fresh(request)?, READ_FRESH)
            } else {
                (false, STATES_FRESH)
            };
            let file = load(user_data);
            let account = account(&file, id)?;
            // A team's states are the same for each of its issues; the key keeps the issue, which names the team.
            let key = json!([action, id, item]).to_string();
            let params = json!({
                "op": action,
                "provider": account.provider,
                "account": wire(user_data, account)?,
                "id": item,
            });
            cached(
                user_data,
                key,
                fresh_for,
                again,
                send(user_data, params, &[id]),
            )
            .await
        }
        "setState" | "comment" => {
            let id = field(request, "accountId", account_ref)?;
            let item = field(request, "id", item_id)?;
            let file = load(user_data);
            let account = account(&file, id)?;
            let mut params = json!({
                "provider": account.provider,
                "account": wire(user_data, account)?,
                "id": item,
            });
            if action == "setState" {
                params["op"] = "set_state".into();
                params["stateId"] = field(request, "stateId", state_id)?.into();
            } else {
                let body = request["body"]
                    .as_str()
                    .map(str::trim)
                    .filter(|body| !body.is_empty() && body.encode_utf16().count() <= 65_536)
                    .ok_or_else(|| invalid("Invalid trackers request: body"))?;
                params["op"] = "comment".into();
                params["body"] = body.into();
            }
            clear_cache(user_data);
            send(user_data, params, &[id]).await
        }
        _ => Err(invalid("Invalid trackers request: action")),
    }
}

/// Checks a draft with the service and answers the account it signs in as (nothing kept yet).
async fn verify(user_data: &Path, draft: &Value) -> Result<(Stored, String), Fault> {
    let text = |key: &str| draft[key].as_str().unwrap_or_default().trim().to_owned();
    if draft["provider"] == "linear" {
        let key = text("apiKey");
        let raw = draft["apiKey"].as_str().unwrap_or_default();
        if raw.encode_utf16().count() > 200
            || !(8..=200).contains(&key.len())
            || !key.bytes().all(|b| (0x21..=0x7e).contains(&b))
        {
            return Err(invalid("Enter a Linear API key"));
        }
        let verified = send(
            user_data,
            json!({ "op": "linear_verify", "authorization": key }),
            &[],
        )
        .await?;
        let viewer = &verified["viewer"];
        let org = &verified["org"];
        let name = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        let url_key = name(&org["urlKey"]);
        let label = Some(name(&org["name"]))
            .filter(|label| !label.is_empty())
            .unwrap_or_else(|| url_key.clone());
        let mut person = json!({ "id": name(&viewer["id"]), "name": name(&viewer["name"]) });
        if !name(&viewer["email"]).is_empty() {
            person["email"] = name(&viewer["email"]).into();
        }
        let site = url::form_urlencoded::byte_serialize(url_key.as_bytes()).collect::<String>();
        return Ok((
            Stored {
                id: account_id("linear", &[&name(&org["id"]), &name(&viewer["id"])]),
                provider: "linear".into(),
                label,
                viewer: person,
                site_url: format!("https://linear.app/{}", site.replace('+', "%20")),
                auth_type: None,
                api_base_url: None,
                email: None,
            },
            key,
        ));
    }
    if draft["provider"] != "jira" {
        return Err(invalid("Invalid trackers accounts request"));
    }
    let site_url = normalize_jira_site(draft["siteUrl"].as_str().unwrap_or_default())?;
    let auth_type = jira_auth_type(&site_url, draft["authType"].as_str().unwrap_or_default());
    let email = text("email");
    let token = text("token");
    let token_ok =
        (1..=2000).contains(&token.len()) && token.bytes().all(|b| (0x20..=0x7e).contains(&b));
    if !token_ok || email.contains(['\r', '\n']) || email.encode_utf16().count() > 320 {
        return Err(invalid(if !email.is_empty() || auth_type == "cloud" {
            "Enter the API token"
        } else {
            "Enter the personal access token"
        }));
    }
    let verified = send(
        user_data,
        json!({
            "op": "jira_verify",
            "siteUrl": site_url,
            "authorization": jira_authorization(Some(&email), &token),
            "server": auth_type == "server",
            "email": !email.is_empty(),
        }),
        &[],
    )
    .await?;
    let viewer = &verified["viewer"];
    let name = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let viewer_id = name(&viewer["id"]);
    let login = if email.is_empty() {
        viewer_id.clone()
    } else {
        email.clone()
    };
    let shown_name = [name(&viewer["name"]), email.clone(), viewer_id.clone()]
        .into_iter()
        .find(|name| !name.is_empty())
        .unwrap_or_default();
    let mut person = json!({ "id": viewer_id, "name": shown_name });
    let shown_email = Some(name(&viewer["email"]))
        .filter(|email| !email.is_empty())
        .unwrap_or_else(|| email.clone());
    if !shown_email.is_empty() {
        person["email"] = shown_email.into();
    }
    let host = url::Url::parse(&site_url)
        .ok()
        .map(|url| {
            let host = url.host_str().unwrap_or_default().to_owned();
            match url.port() {
                Some(port) => format!("{host}:{port}"),
                None => host,
            }
        })
        .unwrap_or_default();
    Ok((
        Stored {
            // Sha-256 of site and login, so another account on the same host stays apart (`site-identity.ts:29-35`).
            id: account_id("jira", &[&site_url, &login.to_lowercase()]),
            provider: "jira".into(),
            label: host,
            viewer: person,
            site_url,
            auth_type: Some(auth_type.into()),
            api_base_url: verified["apiBaseUrl"]
                .as_str()
                .filter(|base| !base.is_empty())
                .map(str::to_owned),
            email: Some(email).filter(|email| !email.is_empty()),
        },
        token,
    ))
}

/// Connects the Linear workspace `api_key` signs in to (a bot's Linear connector file) and answers its account's id.
pub(super) async fn connect_linear(user_data: &Path, api_key: &str) -> Result<String, Fault> {
    let state = accounts(
        user_data,
        &json!({ "action": "connect", "draft": { "provider": "linear", "apiKey": api_key } }),
    )
    .await?;
    match state["selected"]["linear"].as_str() {
        Some(id) if id != "all" => Ok(id.to_owned()),
        _ => Err(Fault::new(
            "tracker_failed",
            "Linear did not select the connected workspace",
        )),
    }
}

/// `trackers:accounts`'s request.
pub async fn accounts(user_data: &Path, request: &Value) -> Result<Value, Fault> {
    let refused = || invalid("Invalid trackers accounts request");
    match request["action"].as_str() {
        Some("remove") => {
            let id = request["id"]
                .as_str()
                .filter(|id| account_ref(id))
                .ok_or_else(refused)?;
            let _guard = lock();
            let mut file = load(user_data);
            file.accounts.retain(|account| account.id != id);
            for provider in PROVIDERS {
                if file.selected.get(provider).and_then(Value::as_str) == Some(id) {
                    let first = first_of(&file.accounts, provider);
                    file.selected.insert(provider.into(), first);
                }
            }
            secrets(user_data).remove(id);
            with_memory(user_data, |memory| {
                memory.refused.remove(id);
                memory.cache.clear();
            });
            write(user_data, &file)?;
            Ok(state(user_data, &file))
        }
        Some("connect") if request["draft"].is_object() => {
            let draft = &request["draft"];
            let sizes_ok = match draft["provider"].as_str() {
                Some("linear") => draft["apiKey"].is_string(),
                Some("jira") => {
                    ["siteUrl", "email", "token"]
                        .iter()
                        .all(|key| draft[*key].is_string())
                        && matches!(draft["authType"].as_str(), Some("cloud" | "server"))
                        && draft["siteUrl"]
                            .as_str()
                            .is_some_and(|s| s.encode_utf16().count() <= 2048)
                        && draft["token"]
                            .as_str()
                            .is_some_and(|s| s.encode_utf16().count() <= 2000)
                }
                _ => false,
            };
            if !sizes_ok {
                return Err(refused());
            }
            let (stored, secret) = verify(user_data, draft).await?;
            let _guard = lock();
            secrets(user_data).save(&stored.id, &secret)?;
            let mut file = load(user_data);
            file.accounts.retain(|account| account.id != stored.id);
            // A newly connected account is the one shown (Orca `upsert(workspace, {select: true})`).
            file.selected
                .insert(stored.provider.clone(), stored.id.clone().into());
            with_memory(user_data, |memory| {
                memory.refused.remove(&stored.id);
                memory.cache.clear();
            });
            file.accounts.push(stored);
            write(user_data, &file)?;
            Ok(state(user_data, &file))
        }
        _ => Err(refused()),
    }
}
