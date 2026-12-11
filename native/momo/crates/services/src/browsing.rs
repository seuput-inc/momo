//! The Preview's browsing history on this computer (Orca's browser history and address suggestions,
//! `browser-pane/history/**`, `address-bar/BrowserAddressBarSuggestionList.tsx`, MIT): the web addresses a Preview
//! page committed, with their titles, for the address bar's suggestions and the start page's recent sites.
//!
//! Kept outside the Preview's browser (panels-sidebar › Side panel: its partitions hold nothing past their window), in
//! `<userData>/preview-history.json` (0600, `{"entries": [{url, title, at, visits}]}`, newest first, at most
//! `MAX_ENTRIES`). Only http(s) addresses without a user name or password are kept; no cookies, no page content.
//! A damaged file reads as no history and is replaced on the next visit. Saved through `write_kept`: on a full disk the
//! list stays in memory and is saved when there is room.

pub mod layout;
pub mod relay;

use momo_base::relock::Relock;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::disk::saves::{waiting_content, write_kept};
use crate::ipc::port::IpcPort;
use crate::ipc::{Caller, Handled, IpcContext};
use crate::server::{Call, Fault, Registry, Reply};

static PREVIEW_HOST_PORT: IpcPort = IpcPort::new(
    "preview_host_unavailable",
    "Preview host service is not connected",
);

const FILE: &str = "preview-history.json";
/// The most addresses kept (Orca keeps about as many); the oldest visit goes first.
pub const MAX_ENTRIES: usize = 500;
const MAX_URL: usize = 2048;
const MAX_TITLE: usize = 300;
/// Suggestions a list answers when the caller names no limit.
const DEFAULT_LIMIT: usize = 8;

/// One read-change-write at a time, so two visits never drop each other.
static LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Entry {
    pub url: String,
    pub title: String,
    /// The last visit, epoch milliseconds.
    pub at: f64,
    pub visits: u32,
}

#[derive(Default, Deserialize, Serialize)]
struct Store {
    entries: Vec<Entry>,
}

pub fn register(registry: &mut Registry) {
    registry.add("preview.relayFrame", relay::frame);
    registry.add("preview.localRelayEvent", relay::local_event);
    registry.add("preview.webDestination", |call| {
        #[derive(Deserialize)]
        struct Destination {
            url: String,
        }
        crate::server::at_once(
            call.params::<Destination>()
                .and_then(|p| Reply::json(&relay::web_destination(&p.url))),
        )
    });
    registry.add("preview.hostIpcPort", |call| {
        PREVIEW_HOST_PORT.open_call(call)
    });
    // The shell records each stopped web document's committed address and title; list, remove and clear are
    // `preview:history` below.
    registry.add("previewHistory.add", |call| Box::pin(add(call)));
}

/// `[tabId, file]` of `preview:open-file` (answered by the core's `ipc/preview.rs`): two strings, a tab id that is
/// not empty, else `Invalid file`.
pub fn open_file_args(args: &[Value]) -> Result<(String, String), Fault> {
    match args {
        [Value::String(tab), Value::String(file), ..] if !tab.is_empty() => {
            Ok((tab.clone(), file.clone()))
        }
        _ => Err(Fault::new("invalid_params", "Invalid file")),
    }
}

/// `[tabId, port]` of `preview:host-port`: a tab id and a TCP port (1–65535, a whole number), else nothing reaches
/// main.
pub fn host_port_args(args: &[Value]) -> Result<(String, u16), Fault> {
    let invalid = || Fault::new("invalid_params", "Invalid port");
    let [Value::String(tab), port, ..] = args else {
        return Err(invalid());
    };
    let port = port
        .as_f64()
        .filter(|port| port.fract() == 0.0 && (1.0..=65_535.0).contains(port))
        .ok_or_else(invalid)?;
    Ok((tab.clone(), port as u16))
}

/// The pool has resolved the caller's remote tab. Main owns its live tunnel on this device.
pub async fn open_host_port(device: &str, tab: &str, port: u16) -> Result<String, Fault> {
    let host = PREVIEW_HOST_PORT.connected().map_err(|_| {
        Fault::new(
            "preview_unavailable",
            "Preview helper service is not connected",
        )
    })?;
    Ok(host
        .ask(
            "hostPort",
            &serde_json::json!({ "device": device, "tab": tab, "port": port }),
        )
        .await?)
}

/// The one host policy for a persistent profile's sign-ins and extensions: only this computer's own app window uses
/// them. A paired phone or web page (a connection or device id), a caller without a window and a main-delegated caller
/// without a native one are refused (`preview:profiles`, and `preview:command` `newTab` in a profile).
fn profile_refusal(caller: &Caller) -> Option<Fault> {
    (caller.window.is_none_or(|id| id <= 0)
        || caller.conn_id.is_some()
        || caller.device_id.is_some()
        || caller.native_window == Some(false))
    .then(|| {
        Fault::new(
            "forbidden",
            "Persistent Preview profiles are only for this computer's own Momo window",
        )
    })
}

/// Check the logical page host is still connected before adding a visual to a tab's catalog membership.
pub fn require_page_host() -> Result<(), Fault> {
    if PREVIEW_HOST_PORT.connected()?.is_closed() {
        return Err(Fault::new("port_closed", "the port to main closed"));
    }
    Ok(())
}

/// Forward the core's prepared `preview:command`. A `newTab` that names a profile opens in its sign-ins, so its caller is held to
/// the profile policy here and main never sees the request; the profile is looked up here too (`profile_ref`), and
/// main gets its `PreviewProfileRef` (`{id, name}`) in place of the id.
pub fn ipc_command(ctx: IpcContext, mut args: Vec<Value>) -> Handled {
    let profile = args
        .first()
        .filter(|r| r.get("action").and_then(Value::as_str) == Some("newTab"))
        .and_then(|r| r.get("profile"))
        .cloned();
    let Some(profile) = profile else {
        return PREVIEW_HOST_PORT.ask_value("command", ctx, args);
    };
    if let Some(fault) = profile_refusal(&ctx.caller) {
        return Box::pin(async move { Err(fault) });
    }
    Box::pin(async move {
        let _opening = PROFILE_TABS.read().await;
        args[0]["profile"] = profile_ref(&ctx, &profile).await?;
        PREVIEW_HOST_PORT.ask_value("command", ctx, args).await
    })
}

/// Where the shell keeps the persistent profiles' list (`momo-shell-preview` `profiles.rs` `ROOT`/`REGISTRY`, written
/// whole through a temporary file); the core only reads it, to know a profile before main does anything with it.
const PROFILES_REGISTRY: &str = "preview-profiles/profiles.json";

/// The `PreviewProfileRef` of the profile `id` names in `registry` (the shell's list), unless it is being deleted.
fn listed_profile(registry: &[u8], id: &str) -> Option<Value> {
    let list: Value = serde_json::from_slice(registry).ok()?;
    let found = list["profiles"]
        .as_array()?
        .iter()
        .find(|profile| profile["id"] == id && profile["deleting"] != true)?;
    Some(serde_json::json!({"id": id, "name": found["name"].as_str()?}))
}

/// The `PreviewProfileRef` (`{id, name}`) of the profile `id` names, read from the shell's list; an id that is not one,
/// or not listed, or a profile being deleted is `Unknown Preview profile` and never reaches main.
pub async fn profile_ref(ctx: &IpcContext, id: &Value) -> Result<Value, Fault> {
    let unknown = || Fault::new("invalid_params", "Unknown Preview profile");
    let id = profile_key(Some(id)).ok_or_else(unknown)?.to_owned();
    let user_data = ctx
        .user_data
        .clone()
        .ok_or_else(|| Fault::new("internal", "momo-core IPC started without userData"))?;
    blocking(move || {
        let registry = std::fs::read(user_data.join(PROFILES_REGISTRY)).unwrap_or_default();
        listed_profile(&registry, &id).ok_or_else(unknown)
    })
    .await
}

/// `preview:profiles` `list`, answered here from the shell's list (`PROFILES_REGISTRY`): every profile with its
/// extensions, as the shell's `previewProfile.list` words them (`tauri-shell` `preview/profiles.rs` `profile_json`, no
/// Chromium extension id). The shell writes the list whole after each change it keeps, so the file is what the shell
/// holds. A list the shell could not read (`momo-shell-preview` `parse_registry`: any id or key that is not 32 lowercase
/// hex, a missing name or version) is no profiles, as the shell then holds none; no file is none too.
fn listed_profiles(registry: &[u8]) -> Value {
    use serde_json::json;

    let strings = |value: &Value| -> Vec<Value> {
        value
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter(|item| item.is_string())
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    };
    let parse = || -> Option<Vec<Value>> {
        let list: Value = serde_json::from_slice(registry).ok()?;
        let mut profiles = Vec::new();
        for item in list["profiles"].as_array()? {
            let id = profile_key(Some(&item["id"]))?;
            let mut extensions = Vec::new();
            for ext in item["extensions"].as_array().map_or(&[][..], Vec::as_slice) {
                extensions.push(json!({
                    "key": profile_key(Some(&ext["key"]))?,
                    "name": ext["name"].as_str()?,
                    "version": ext["version"].as_str()?,
                    "permissions": strings(&ext["permissions"]),
                    "dangerous": strings(&ext["dangerous"]),
                }));
            }
            profiles.push(json!({
                "id": id,
                "name": item["name"].as_str()?,
                "created": item["created"].as_u64().unwrap_or(0),
                "deleting": item["deleting"].as_bool().unwrap_or(false),
                "extensions": extensions,
            }));
        }
        Some(profiles)
    };
    Value::Array(parse().unwrap_or_default())
}

/// `preview:profiles` `list` read from the shell's list in `userData`.
pub async fn profiles_list(ctx: &IpcContext) -> Result<Value, Fault> {
    let user_data = ctx
        .user_data
        .clone()
        .ok_or_else(|| Fault::new("internal", "momo-core IPC started without userData"))?;
    blocking(
        move || match std::fs::read(user_data.join(PROFILES_REGISTRY)) {
            Ok(registry) => Ok(listed_profiles(&registry)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Ok(Value::Array(Vec::new()))
            }
            Err(error) => Err(Fault::new(
                "internal",
                format!("Could not read the Preview profiles list: {error}"),
            )),
        },
    )
    .await
}

/// The longest name a Preview profile may have, in characters (`PREVIEW_PROFILE_NAME_MAX`, the shell's `MAX_NAME`).
const PROFILE_NAME_MAX: usize = 40;

/// A profile id, extension key or review token: 32 lowercase hex (the shell's own ids), never a name or a path.
fn profile_key(value: Option<&Value>) -> Option<&str> {
    value?.as_str().filter(|key| {
        key.len() == 32
            && key
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

/// A name a profile may have: trimmed, 1 to `PROFILE_NAME_MAX` characters, no control characters.
fn profile_name(value: Option<&Value>) -> Option<&str> {
    let name = value?.as_str()?.trim();
    (!name.is_empty()
        && name.chars().count() <= PROFILE_NAME_MAX
        && !name.chars().any(char::is_control))
    .then_some(name)
}

/// The `PreviewProfilesRequest` (`src/shared/preview-profiles.ts`) `raw` names when it is exactly one well-formed
/// request (its own keys and no others), rebuilt from the checked fields; else None.
fn profiles_request(raw: Option<&Value>) -> Option<Value> {
    use serde_json::json;

    let request = raw?.as_object()?;
    let field = |key: &str| request.get(key);
    let (keys, checked): (&[&str], Value) = match request.get("action")?.as_str()? {
        "list" => (&["action"], json!({"action": "list"})),
        "create" => (
            &["action", "name"],
            json!({"action": "create", "name": profile_name(field("name"))?}),
        ),
        "delete" => (
            &["action", "id"],
            json!({"action": "delete", "id": profile_key(field("id"))?}),
        ),
        "pickExtension" => (
            &["action", "profile"],
            json!({"action": "pickExtension", "profile": profile_key(field("profile"))?}),
        ),
        "addExtension" => (
            &["action", "consent", "profile", "token"],
            json!({
                "action": "addExtension",
                "profile": profile_key(field("profile"))?,
                "token": profile_key(field("token"))?,
                "consent": field("consent")?.as_bool()?,
            }),
        ),
        "discardExtension" => (
            &["action", "profile", "token"],
            json!({
                "action": "discardExtension",
                "profile": profile_key(field("profile"))?,
                "token": profile_key(field("token"))?,
            }),
        ),
        "revokeExtension" => (
            &["action", "key", "profile"],
            json!({
                "action": "revokeExtension",
                "profile": profile_key(field("profile"))?,
                "key": profile_key(field("key"))?,
            }),
        ),
        _ => return None,
    };
    (request.len() == keys.len() && keys.iter().all(|key| request.contains_key(*key)))
        .then_some(checked)
}

/// `preview:profiles`' caller and request, checked before anything is asked (the core's `ipc/preview.rs` answers it):
/// opt-in persistent Preview profiles and their extensions. Only this computer's own app window manages them
/// (`profile_refusal`; `IPC_POLICY` already makes it a `boundary`), and a malformed request is refused. The checked
/// request, rebuilt from its own fields.
pub fn profiles_checked(ctx: &IpcContext, args: &[Value]) -> Result<Value, Fault> {
    if let Some(fault) = profile_refusal(&ctx.caller) {
        return Err(fault);
    }
    profiles_request(args.first())
        .ok_or_else(|| Fault::new("invalid_params", "Invalid Preview profiles request"))
}

/// A deletion closes the profile's logical tabs and removes the shell registry entry in one write section.
/// A concurrent tab open must either finish first or look the profile up after deletion.
pub static PROFILE_TABS: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());

/// Close the logical tabs still owned by main, including those unloaded by Memory Saver.
/// The core waits for this acknowledgement before it asks the shell to remove the profile.
pub fn close_profile_tabs(ctx: IpcContext, id: Value) -> Handled {
    PREVIEW_HOST_PORT.ask_void("closeProfileTabs", ctx, vec![id])
}

/// Direct core IPC `preview:page`.
pub fn ipc_page(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PREVIEW_HOST_PORT.ask_value("page", ctx, args)
}

/// Direct core IPC `preview:stream-poll`.
pub fn ipc_stream_poll(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PREVIEW_HOST_PORT.ask_value("streamPoll", ctx, args)
}

/// Direct core IPC `preview:stream-input`.
pub fn ipc_stream_input(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PREVIEW_HOST_PORT.ask_void("streamInput", ctx, args)
}

/// Direct core IPC `preview:stream-dialog`.
pub fn ipc_stream_dialog(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PREVIEW_HOST_PORT.ask_void("streamDialog", ctx, args)
}

/// The longest selection `preview:stream-copy` answers, in UTF-16 code units as main's `slice` counted.
pub const SELECTION_MAX_CHARS: usize = 100_000;
/// The largest PDF `preview:stream-pdf` sends over a paired link.
pub const PDF_MAX_BYTES: usize = 5 * 1024 * 1024;

/// The page main names for a PDF or a selection (`pageTarget`): the shell's contents id and the page's title.
#[derive(Debug, Deserialize, PartialEq)]
pub struct PageTarget {
    pub page: u64,
    #[serde(default)]
    pub title: String,
}

/// Which Preview page `purpose` works on: main answers from its logical tab table (`pageTarget`) with the checks its
/// `savePdf`, `streamCopy` and `streamPdf` made (the caller's own window or paired viewer, a page that is loaded and
/// not crashed, a freed tab woken first). The page's work is then the shell's (`previewPage.*`).
pub async fn page_target(ctx: IpcContext, purpose: &'static str) -> Result<PageTarget, Fault> {
    let target = PREVIEW_HOST_PORT
        .ask("pageTarget", ctx, vec![Value::from(purpose)])
        .await?;
    serde_json::from_value(target).map_err(|_| Fault::new("internal", "Invalid Preview page"))
}

/// A page title as a file name (main's `pdfName`): runs of characters a file name cannot hold and runs of control
/// characters each become one space; trimmed; at most 100 UTF-16 code units (a character is never split); empty
/// is `page`.
pub fn pdf_name(title: &str) -> String {
    let mut spaced = String::with_capacity(title.len());
    let mut run: Option<bool> = None;
    for ch in title.chars() {
        let kind = if matches!(ch, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
            Some(false)
        } else if ch.is_control() {
            Some(true)
        } else {
            None
        };
        if kind.is_none() {
            spaced.push(ch);
        } else if kind != run {
            spaced.push(' ');
        }
        run = kind;
    }
    let name = utf16_prefix(spaced.trim(), 100);
    if name.is_empty() {
        "page".to_owned()
    } else {
        name.to_owned()
    }
}

/// `text` cut to at most `units` UTF-16 code units, on a character boundary.
pub fn utf16_prefix(text: &str, units: usize) -> &str {
    let mut used = 0;
    for (index, ch) in text.char_indices() {
        used += ch.len_utf16();
        if used > units {
            return &text[..index];
        }
    }
    text
}

/// The bytes a standard base64 text holds.
pub fn base64_bytes(base64: &str) -> usize {
    let padding = base64
        .bytes()
        .rev()
        .take_while(|&byte| byte == b'=')
        .count();
    (base64.len() / 4 * 3).saturating_sub(padding)
}

/// A web address the history may keep: http(s), no user name or password, not too long.
fn keepable(url: &str) -> bool {
    if url.len() > MAX_URL {
        return false;
    }
    let rest = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"));
    rest.is_some_and(|rest| {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        !authority.is_empty()
            && !authority.contains('@')
            && url::Url::parse(url)
                .is_ok_and(|parsed| parsed.username().is_empty() && parsed.password().is_none())
    })
}

fn load(file: &Path) -> Store {
    let bytes = waiting_content(file).or_else(|| std::fs::read(file).ok());
    bytes
        .and_then(|bytes| serde_json::from_slice::<Store>(&bytes).ok())
        .map(|mut store| {
            store.entries.retain(|entry| keepable(&entry.url));
            store.entries.truncate(MAX_ENTRIES);
            store
        })
        .unwrap_or_default()
}

fn save(file: &Path, store: &Store) -> Result<(), Fault> {
    let bytes = serde_json::to_vec(store)
        .map_err(|_| Fault::new("internal", "Could not encode the Preview's history"))?;
    write_kept(file, &bytes, Some(0o600), 0o700).map(|_| ())
}

/// The title cut to `MAX_TITLE` characters, never inside one.
fn title(text: &str) -> String {
    text.trim().chars().take(MAX_TITLE).collect()
}

/// `url` visited at `at`: it moves to the front with the newest title (an empty one keeps the last), one more visit.
fn visited(store: &mut Store, url: &str, page_title: &str, at: f64) {
    let earlier = store
        .entries
        .iter()
        .position(|entry| entry.url == url)
        .map(|index| store.entries.remove(index));
    let page_title = title(page_title);
    let entry = match earlier {
        Some(entry) => Entry {
            title: if page_title.is_empty() {
                entry.title
            } else {
                page_title
            },
            at,
            visits: entry.visits.saturating_add(1),
            url: entry.url,
        },
        None => Entry {
            url: url.to_owned(),
            title: page_title,
            at,
            visits: 1,
        },
    };
    store.entries.insert(0, entry);
    store.entries.truncate(MAX_ENTRIES);
}

/// What `query` suggests (case ignored, in the address or the title): an address whose host starts with it first, then
/// the most visited, then the newest. No query: the newest.
fn suggestions(store: &Store, query: &str, limit: usize) -> Vec<Entry> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return store.entries.iter().take(limit).cloned().collect();
    }
    let bare = |url: &str| {
        let url = url
            .strip_prefix("https://")
            .or_else(|| url.strip_prefix("http://"))
            .unwrap_or(url);
        url.strip_prefix("www.").unwrap_or(url).to_lowercase()
    };
    let mut found: Vec<(bool, &Entry)> = store
        .entries
        .iter()
        .filter(|entry| {
            entry.url.to_lowercase().contains(&query) || entry.title.to_lowercase().contains(&query)
        })
        .map(|entry| (bare(&entry.url).starts_with(&query), entry))
        .collect();
    found.sort_by(|(a_prefix, a), (b_prefix, b)| {
        b_prefix
            .cmp(a_prefix)
            .then(b.visits.cmp(&a.visits))
            .then(b.at.total_cmp(&a.at))
    });
    found
        .into_iter()
        .take(limit)
        .map(|(_, entry)| entry.clone())
        .collect()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AddParams {
    user_data: PathBuf,
    url: String,
    #[serde(default)]
    title: String,
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, Fault> + Send + 'static,
) -> Result<T, Fault> {
    crate::server::on_pool(work, "The Preview's disk work panicked").await?
}

fn now_ms() -> f64 {
    momo_base::clock::wall_ms() as f64
}

async fn add(call: Call) -> Result<Reply, Fault> {
    let AddParams {
        user_data,
        url,
        title,
    } = call.params()?;
    // An address it may not keep (a credential in it, another scheme) is skipped, never an error for the page.
    if !keepable(&url) {
        return Reply::json(&false);
    }
    blocking(move || {
        let _held = LOCK.relock();
        let file = user_data.join(FILE);
        let mut store = load(&file);
        visited(&mut store, &url, &title, now_ms());
        save(&file, &store)?;
        Reply::json(&true)
    })
    .await
}

const IPC_QUERY_MAX: usize = 2048;
const IPC_URL_MAX: usize = 4096;
const IPC_LIMIT_MAX: usize = 50;

enum HistoryRequest {
    List { query: String, limit: usize },
    Remove { url: String },
    Clear,
}

fn parse_history_request(raw: &Value) -> Result<HistoryRequest, Fault> {
    let invalid = || Fault::new("invalid_params", "Invalid preview history request");
    let obj = raw.as_object().ok_or_else(invalid)?;
    match obj.get("action").and_then(Value::as_str) {
        Some("list") => {
            let query = obj
                .get("query")
                .and_then(Value::as_str)
                .ok_or_else(invalid)?;
            if query.encode_utf16().count() > IPC_QUERY_MAX {
                return Err(invalid());
            }
            let limit = match obj.get("limit") {
                None => DEFAULT_LIMIT,
                Some(value) => {
                    let n = value
                        .as_u64()
                        .or_else(|| {
                            let f = value.as_f64()?;
                            (f.is_finite() && f.fract() == 0.0 && f >= 0.0).then_some(f as u64)
                        })
                        .ok_or_else(invalid)?;
                    let n = usize::try_from(n).map_err(|_| invalid())?;
                    if !(1..=IPC_LIMIT_MAX).contains(&n) {
                        return Err(invalid());
                    }
                    n
                }
            };
            Ok(HistoryRequest::List {
                query: query.to_owned(),
                limit,
            })
        }
        Some("remove") => {
            let url = obj.get("url").and_then(Value::as_str).ok_or_else(invalid)?;
            if url.encode_utf16().count() > IPC_URL_MAX {
                return Err(invalid());
            }
            Ok(HistoryRequest::Remove {
                url: url.to_owned(),
            })
        }
        Some("clear") => Ok(HistoryRequest::Clear),
        _ => Err(invalid()),
    }
}

/// Core IPC handler for `preview:history` (routed directly from `tauri-shell` via H(c)).
pub fn ipc_history(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let user_data = ctx
            .user_data
            .ok_or_else(|| Fault::new("internal", "momo-core IPC started without userData"))?;
        let raw = args.first().unwrap_or(&Value::Null);
        match parse_history_request(raw)? {
            HistoryRequest::List { query, limit } => {
                let entries = blocking(move || {
                    let _held = LOCK.relock();
                    Ok(suggestions(&load(&user_data.join(FILE)), &query, limit))
                })
                .await?;
                let value = serde_json::to_value(&entries).map_err(Fault::internal)?;
                Ok(Some(value))
            }
            HistoryRequest::Remove { url } => {
                blocking(move || {
                    let _held = LOCK.relock();
                    let file = user_data.join(FILE);
                    let mut store = load(&file);
                    let before = store.entries.len();
                    store.entries.retain(|entry| entry.url != url);
                    if store.entries.len() != before {
                        save(&file, &store)?;
                    }
                    Ok(())
                })
                .await?;
                Ok(Some(Value::Null))
            }
            HistoryRequest::Clear => {
                blocking(move || {
                    let _held = LOCK.relock();
                    save(&user_data.join(FILE), &Store::default())
                })
                .await?;
                Ok(Some(Value::Null))
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(urls: &[(&str, &str, f64, u32)]) -> Store {
        Store {
            entries: urls
                .iter()
                .map(|(url, title, at, visits)| Entry {
                    url: (*url).to_owned(),
                    title: (*title).to_owned(),
                    at: *at,
                    visits: *visits,
                })
                .collect(),
        }
    }

    #[test]
    fn keeps_only_web_addresses_without_credentials() {
        assert!(keepable("http://localhost:3000/"));
        assert!(keepable("https://example.com/a?b#c"));
        assert!(!keepable("https://user:pw@example.com/"));
        assert!(!keepable("file:///etc/passwd"));
        assert!(!keepable("omp-visual://v1-abc/index.html"));
        assert!(!keepable("http:///path"));
        assert!(!keepable("https://bad host/"));
        assert!(!keepable("http://example.com:99999/"));
        assert!(!keepable("chrome-error://chromewebdata/"));
        assert!(!keepable(&format!(
            "https://example.com/{}",
            "a".repeat(MAX_URL)
        )));
    }

    #[test]
    fn a_visit_moves_its_address_to_the_front_and_counts_it() {
        let mut kept = store(&[
            ("https://a.test/", "A", 1.0, 1),
            ("https://b.test/", "B", 2.0, 4),
        ]);
        visited(&mut kept, "https://b.test/", "", 3.0);
        visited(&mut kept, "https://c.test/", "  C  ", 4.0);
        let read: Vec<(&str, &str, u32)> = kept
            .entries
            .iter()
            .map(|entry| (entry.url.as_str(), entry.title.as_str(), entry.visits))
            .collect();
        // An empty title keeps the one seen before.
        assert_eq!(
            read,
            [
                ("https://c.test/", "C", 1),
                ("https://b.test/", "B", 5),
                ("https://a.test/", "A", 1)
            ]
        );
    }

    #[test]
    fn keeps_the_newest_addresses_up_to_the_cap() {
        let mut kept = Store::default();
        for index in 0..MAX_ENTRIES + 3 {
            visited(
                &mut kept,
                &format!("https://site{index}.test/"),
                "",
                index as f64,
            );
        }
        assert_eq!(kept.entries.len(), MAX_ENTRIES);
        assert_eq!(
            kept.entries[0].url,
            format!("https://site{}.test/", MAX_ENTRIES + 2)
        );
        assert!(
            !kept
                .entries
                .iter()
                .any(|entry| entry.url == "https://site0.test/")
        );
    }

    #[test]
    fn suggests_a_host_that_starts_with_the_query_before_other_matches() {
        let kept = store(&[
            ("https://docs.example.com/local", "Docs", 9.0, 9),
            ("http://localhost:5173/", "Vite", 1.0, 1),
            ("https://www.localhost.dev/", "Other", 2.0, 2),
            ("https://unrelated.test/", "Nothing", 3.0, 3),
        ]);
        let urls: Vec<String> = suggestions(&kept, "LOCAL", 8)
            .into_iter()
            .map(|entry| entry.url)
            .collect();
        assert_eq!(
            urls,
            [
                "https://www.localhost.dev/",
                "http://localhost:5173/",
                "https://docs.example.com/local"
            ]
        );
        assert_eq!(suggestions(&kept, "", 2).len(), 2);
        assert_eq!(
            suggestions(&kept, "vite", 8)[0].url,
            "http://localhost:5173/"
        );
    }

    #[test]
    fn a_damaged_file_reads_as_no_history() {
        let dir = std::env::temp_dir().join(format!("momo-browsing-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(FILE);
        std::fs::write(&file, b"{not json").unwrap();
        assert!(load(&file).entries.is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn ipc_history_validates_lists_removes_and_clears() {
        use serde_json::json;

        let dir = std::env::temp_dir().join(format!("momo-browsing-ipc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        save(
            &dir.join(FILE),
            &store(&[
                ("https://alpha.test/", "Alpha", 2.0, 2),
                ("https://beta.test/", "Beta", 1.0, 1),
            ]),
        )
        .unwrap();

        let ctx = IpcContext {
            caller: crate::ipc::Caller {
                key: "w1".into(),
                window: Some(1),
                conn_id: None,
                device_id: None,
                schedule_reservation_id: None,
                native_window: None,
            },
            user_data: Some(dir.clone()),
        };

        let listed = ipc_history(
            ctx.clone(),
            vec![json!({"action": "list", "query": "", "limit": 1})],
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(listed.as_array().unwrap().len(), 1);
        assert_eq!(listed[0]["url"], "https://alpha.test/");

        let removed = ipc_history(
            ctx.clone(),
            vec![json!({"action": "remove", "url": "https://alpha.test/"})],
        )
        .await
        .unwrap();
        assert_eq!(removed, Some(Value::Null));

        let remaining = ipc_history(ctx.clone(), vec![json!({"action": "list", "query": ""})])
            .await
            .unwrap()
            .unwrap();
        assert_eq!(remaining.as_array().unwrap().len(), 1);
        assert_eq!(remaining[0]["url"], "https://beta.test/");

        let cleared = ipc_history(ctx.clone(), vec![json!({"action": "clear"})])
            .await
            .unwrap();
        assert_eq!(cleared, Some(Value::Null));
        let empty = ipc_history(ctx.clone(), vec![json!({"action": "list", "query": ""})])
            .await
            .unwrap()
            .unwrap();
        assert_eq!(empty, json!([]));

        for bad in [
            json!(null),
            json!({"action": "unknown"}),
            json!({"action": "list", "query": 5}),
            json!({"action": "list", "query": "", "limit": 0}),
            json!({"action": "list", "query": "", "limit": 51}),
            json!({"action": "list", "query": "", "limit": 1.5}),
            json!({"action": "list", "query": "", "limit": null}),
            json!({"action": "list", "query": "a".repeat(2049)}),
            json!({"action": "remove", "url": "a".repeat(4097)}),
        ] {
            let err = ipc_history(ctx.clone(), vec![bad]).await.unwrap_err();
            assert_eq!(err.code, "invalid_params");
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn host_port_sends_only_the_resolved_remote_tab_and_port() {
        use std::sync::Arc;

        use serde_json::json;

        use crate::ports::{Port, apply_answer};
        use crate::server::Events;

        let _guard = crate::ipc::TEST_LOCK.lock().await;
        PREVIEW_HOST_PORT.replace(None);

        assert_eq!(
            open_host_port("device", "tab-2", 3000)
                .await
                .err()
                .unwrap()
                .code,
            "preview_unavailable"
        );
        // Malformed arguments are refused here, before main is asked (no frame is sent for them below).
        for args in [
            vec![],
            vec![json!("tab-1")],
            vec![json!(1), json!("index.html")],
            vec![json!("tab-1"), json!(null)],
            vec![json!(""), json!("index.html")],
        ] {
            let fault = open_file_args(&args).unwrap_err();
            assert_eq!(
                (&*fault.code, fault.message.as_str()),
                ("invalid_params", "Invalid file")
            );
        }
        assert_eq!(
            open_file_args(&[json!("tab-1"), json!("index.html"), json!("extra")]).unwrap(),
            ("tab-1".to_owned(), "index.html".to_owned())
        );
        for args in [
            vec![],
            vec![json!("tab-2")],
            vec![json!(2), json!(3000)],
            vec![json!("tab-2"), json!(0)],
            vec![json!("tab-2"), json!(65_536)],
            vec![json!("tab-2"), json!(-1)],
            vec![json!("tab-2"), json!(80.5)],
            vec![json!("tab-2"), json!("3000")],
        ] {
            let fault = host_port_args(&args).unwrap_err();
            assert_eq!(
                (&*fault.code, fault.message.as_str()),
                ("invalid_params", "Invalid port")
            );
        }

        let (events, _tx, mut frames) = Events::capture();
        let port = Port::open(&events, 93_005, Value::Null).unwrap();
        PREVIEW_HOST_PORT.replace(Some(Arc::clone(&port)));

        // A whole number sent as a float (a JS number) reaches main as the integer port; extra arguments are dropped.
        assert_eq!(
            host_port_args(&[json!(""), json!(3000.0), json!("extra")]).unwrap(),
            (String::new(), 3000)
        );
        let host_port = tokio::spawn(open_host_port("device", "tab-2", 3000));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "hostPort");
        assert_eq!(
            parsed["data"]["args"],
            json!({"device": "device", "tab": "tab-2", "port": 3000})
        );
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#""http://localhost:41234/""#),
        );
        assert_eq!(host_port.await.unwrap().unwrap(), "http://localhost:41234/");

        PREVIEW_HOST_PORT.replace(None);
    }

    #[tokio::test]
    async fn forwards_preview_host_and_stream_channels_over_port() {
        use std::sync::Arc;

        use serde_json::json;

        use crate::ipc::Caller;
        use crate::ports::{Port, apply_answer};
        use crate::server::Events;

        let _guard = crate::ipc::TEST_LOCK.lock().await;
        PREVIEW_HOST_PORT.replace(None);

        let desktop = IpcContext {
            caller: Caller {
                key: "w5".into(),
                window: Some(5),
                conn_id: None,
                device_id: None,
                schedule_reservation_id: None,
                native_window: None,
            },
            user_data: None,
        };
        let web = IpcContext {
            caller: Caller {
                key: "c9".into(),
                window: Some(-2),
                conn_id: Some("9".into()),
                device_id: Some("phone-1".into()),
                schedule_reservation_id: None,
                native_window: None,
            },
            user_data: None,
        };

        assert_eq!(
            ipc_command(desktop.clone(), vec![])
                .await
                .err()
                .unwrap()
                .code,
            "preview_host_unavailable"
        );

        let (events, _tx, mut frames) = Events::capture();
        let port = Port::open(&events, 93_102, Value::Null).unwrap();
        PREVIEW_HOST_PORT.replace(Some(Arc::clone(&port)));

        let cmd = tokio::spawn(ipc_command(
            desktop.clone(),
            vec![json!({"action": "reload"})],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "command");
        assert_eq!(parsed["data"]["args"]["caller"]["window"], 5);
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"url":"http://localhost:3000/"}"#),
        );
        assert_eq!(
            cmd.await.unwrap().unwrap(),
            Some(json!({"url": "http://localhost:3000/"}))
        );

        let target = tokio::spawn(page_target(desktop.clone(), "savePdf"));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "pageTarget");
        assert_eq!(parsed["data"]["args"]["args"], json!(["savePdf"]));
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"page":41,"title":"Docs"}"#),
        );
        assert_eq!(
            target.await.unwrap().unwrap(),
            PageTarget {
                page: 41,
                title: "Docs".into()
            }
        );

        let page = tokio::spawn(ipc_page(desktop, vec![json!({"action": "cancel"})]));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "page");
        apply_answer(&port, parsed["data"]["ask"].as_u64().unwrap(), Ok("null"));
        assert_eq!(page.await.unwrap().unwrap(), Some(Value::Null));

        let poll = tokio::spawn(ipc_stream_poll(web.clone(), vec![json!({"ack": null})]));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "streamPoll");
        assert_eq!(parsed["data"]["args"]["caller"]["connId"], "9");
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"frame":null,"dialogs":[]}"#),
        );
        assert_eq!(
            poll.await.unwrap().unwrap(),
            Some(json!({"frame": null, "dialogs": []}))
        );

        let input = tokio::spawn(ipc_stream_input(
            web.clone(),
            vec![json!([{"t": "tap", "x": 0.5, "y": 0.5}])],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "streamInput");
        apply_answer(&port, parsed["data"]["ask"].as_u64().unwrap(), Ok("null"));
        assert_eq!(input.await.unwrap().unwrap(), None);

        let dialog = tokio::spawn(ipc_stream_dialog(
            web.clone(),
            vec![json!({"id": 1, "accept": true})],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "streamDialog");
        apply_answer(&port, parsed["data"]["ask"].as_u64().unwrap(), Ok("null"));
        assert_eq!(dialog.await.unwrap().unwrap(), None);

        PREVIEW_HOST_PORT.replace(None);
    }

    #[test]
    fn a_pdf_is_named_after_its_page_as_main_named_it() {
        assert_eq!(pdf_name("Docs: a/b?"), "Docs  a b");
        assert_eq!(pdf_name("a<>|b"), "a b");
        assert_eq!(pdf_name("line\n\tbreak"), "line break");
        assert_eq!(pdf_name(" :: "), "page");
        assert_eq!(pdf_name(""), "page");
        assert_eq!(pdf_name(&"x".repeat(120)).len(), 100);
        // A character outside the BMP counts two units and is never split.
        assert_eq!(pdf_name(&format!("{}😀", "x".repeat(99))), "x".repeat(99));
    }

    #[test]
    fn a_selection_is_cut_in_utf16_units_and_a_pdf_measured_in_bytes() {
        assert_eq!(utf16_prefix("héllo", 3), "hél");
        assert_eq!(utf16_prefix("a😀b", 2), "a");
        assert_eq!(utf16_prefix("a😀b", 3), "a😀");
        assert_eq!(base64_bytes("AA=="), 1);
        assert_eq!(base64_bytes("AAA="), 2);
        assert_eq!(base64_bytes("AAAA"), 3);
        assert_eq!(base64_bytes(""), 0);
    }

    #[test]
    fn profiles_list_words_the_shells_list_and_reads_an_unreadable_one_as_none() {
        use serde_json::json;

        const ID: &str = "0123456789abcdef0123456789abcdef";
        const KEY: &str = "fedcba9876543210fedcba9876543210";
        let registry = json!({"version": 1, "profiles": [{
            "id": ID, "name": "Work", "created": 7, "deleting": false,
            "extensions": [{"key": KEY, "id": "chromium-id", "name": "Ext", "version": "1.0",
                "permissions": ["tabs", 3], "dangerous": []}],
        }], "revoked": [{"profile": ID, "id": "old"}]});
        assert_eq!(
            listed_profiles(registry.to_string().as_bytes()),
            json!([{"id": ID, "name": "Work", "created": 7, "deleting": false, "extensions": [
                {"key": KEY, "name": "Ext", "version": "1.0", "permissions": ["tabs"], "dangerous": []},
            ]}])
        );
        // Optional fields as the shell reads them.
        assert_eq!(
            listed_profiles(
                json!({"profiles": [{"id": ID, "name": "W"}]})
                    .to_string()
                    .as_bytes()
            ),
            json!([{"id": ID, "name": "W", "created": 0, "deleting": false, "extensions": []}])
        );
        for unreadable in [
            "not json".to_owned(),
            json!({"version": 1}).to_string(),
            json!({"profiles": [{"id": ID, "name": "W"}, {"id": "../x", "name": "X"}]}).to_string(),
            json!({"profiles": [{"id": ID}]}).to_string(),
            json!({"profiles": [{"id": ID, "name": "W", "extensions": [{"key": KEY, "name": "E"}]}]})
                .to_string(),
            json!({"profiles": [{"id": ID, "name": "W", "extensions": [{"key": "K", "name": "E", "version": "1"}]}]})
                .to_string(),
        ] {
            assert_eq!(listed_profiles(unreadable.as_bytes()), json!([]), "{unreadable}");
        }
    }

    #[tokio::test]
    async fn profiles_list_without_a_list_is_none() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        let user_data = tempfile::tempdir().unwrap();
        let ctx = IpcContext {
            caller: crate::ipc::Caller {
                key: "w5".into(),
                window: Some(5),
                conn_id: None,
                device_id: None,
                schedule_reservation_id: None,
                native_window: None,
            },
            user_data: Some(user_data.path().to_path_buf()),
        };
        let listed = profiles_list(&ctx).await.unwrap();
        assert_eq!(listed, serde_json::json!([]));
    }

    #[test]
    fn profiles_request_accepts_exactly_one_well_formed_request() {
        use serde_json::json;

        const ID: &str = "0123456789abcdef0123456789abcdef";
        const TOKEN: &str = "fedcba9876543210fedcba9876543210";
        let parse = |raw: Value| profiles_request(Some(&raw));
        assert_eq!(
            parse(json!({"action": "list"})),
            Some(json!({"action": "list"}))
        );
        assert_eq!(
            parse(json!({"action": "create", "name": "  업무  "})),
            Some(json!({"action": "create", "name": "업무"}))
        );
        assert!(parse(json!({"action": "create", "name": "x".repeat(PROFILE_NAME_MAX)})).is_some());
        assert_eq!(
            parse(
                json!({"action": "addExtension", "profile": ID, "token": TOKEN, "consent": true})
            ),
            Some(json!({"action": "addExtension", "profile": ID, "token": TOKEN, "consent": true}))
        );
        assert_eq!(
            parse(json!({"action": "revokeExtension", "profile": ID, "key": TOKEN})),
            Some(json!({"action": "revokeExtension", "profile": ID, "key": TOKEN}))
        );
        for bad in [
            Value::Null,
            json!("list"),
            json!({"action": "list", "path": "/x"}),
            json!({"action": "create", "name": ""}),
            json!({"action": "create", "name": "   "}),
            json!({"action": "create", "name": "x".repeat(PROFILE_NAME_MAX + 1)}),
            json!({"action": "create", "name": "a\nb"}),
            json!({"action": "create", "name": "a\u{0085}b"}),
            json!({"action": "create", "name": 3}),
            json!({"action": "delete", "id": "../x"}),
            json!({"action": "delete", "id": ID.to_uppercase()}),
            json!({"action": "delete", "id": format!("{ID}0")}),
            json!({"action": "delete", "id": ID, "path": "C:\\"}),
            json!({"action": "pickExtension", "profile": ID, "path": "C:\\ext"}),
            json!({"action": "addExtension", "profile": ID, "token": TOKEN}),
            json!({"action": "addExtension", "profile": ID, "token": TOKEN, "consent": "yes"}),
            json!({"action": "discardExtension", "profile": ID}),
            json!({"action": "revokeExtension", "profile": ID}),
            json!({"action": "readCredentials", "profile": ID}),
        ] {
            assert_eq!(parse(bad.clone()), None, "{bad}");
        }
        assert_eq!(profiles_request(None), None);
    }

    #[tokio::test]
    async fn profiles_and_profile_tabs_refuse_paired_callers_and_malformed_requests_before_main() {
        use std::sync::Arc;

        use serde_json::json;

        use crate::ipc::Caller;
        use crate::ports::{Port, apply_answer};
        use crate::server::Events;

        const WORK: &str = "0123456789abcdef0123456789abcdef";
        const GONE: &str = "fedcba9876543210fedcba9876543210";
        const UNKNOWN: &str = "cccccccccccccccccccccccccccccccc";
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        // The shell's list: WORK, and GONE still being deleted.
        let user_data = tempfile::tempdir().unwrap();
        std::fs::create_dir(user_data.path().join("preview-profiles")).unwrap();
        std::fs::write(
            user_data.path().join(PROFILES_REGISTRY),
            json!({"version": 1, "profiles": [
                {"id": WORK, "name": "Work", "created": 1, "deleting": false, "extensions": []},
                {"id": GONE, "name": "Gone", "created": 1, "deleting": true, "extensions": []},
            ]})
            .to_string(),
        )
        .unwrap();
        let caller = |window: Option<i64>,
                      conn: Option<&str>,
                      device: Option<&str>,
                      native: Option<bool>| {
            IpcContext {
                caller: Caller {
                    key: "w5".into(),
                    window,
                    conn_id: conn.map(Into::into),
                    device_id: device.map(Into::into),
                    schedule_reservation_id: None,
                    native_window: native,
                },
                user_data: Some(user_data.path().to_path_buf()),
            }
        };
        let (events, _tx, mut frames) = Events::capture();
        let port = Port::open(&events, 93_103, Value::Null).unwrap();
        PREVIEW_HOST_PORT.replace(Some(Arc::clone(&port)));

        for refused in [
            caller(Some(-2), None, None, None),
            caller(Some(0), None, None, None),
            caller(Some(-2), Some("9"), Some("phone-1"), None),
            caller(Some(5), Some("9"), None, None),
            caller(Some(5), None, Some("phone-1"), None),
            caller(None, None, None, None),
            caller(Some(5), None, None, Some(false)),
        ] {
            let fault = profiles_checked(&refused, &[json!({"action": "list"})]).unwrap_err();
            assert_eq!(fault.code, "forbidden");
            assert!(fault.message.contains("this computer's own Momo window"));
            // Nor does a tab of theirs open in a profile (`preview:command` `newTab`).
            let fault = ipc_command(
                refused,
                vec![json!({"action": "newTab", "profile": "0123456789abcdef0123456789abcdef"})],
            )
            .await
            .unwrap_err();
            assert_eq!(fault.code, "forbidden");
        }
        let fault = profiles_checked(
            &caller(Some(5), None, None, None),
            &[json!({"action": "delete", "id": "../x"})],
        )
        .unwrap_err();
        assert_eq!(fault.code, "invalid_params");
        // A profile not listed, or being deleted, opens no tab (nor a folder dialog: the core's `ipc/preview.rs`).
        for id in [UNKNOWN, GONE, "Work"] {
            let own = caller(Some(5), None, None, None);
            let fault = ipc_command(
                own.clone(),
                vec![json!({"action": "newTab", "profile": id})],
            )
            .await
            .unwrap_err();
            assert_eq!(fault.message, "Unknown Preview profile");
            let fault = profile_ref(&own, &json!(id)).await.unwrap_err();
            assert_eq!(fault.code, "invalid_params");
        }
        assert!(frames.try_recv().is_err(), "nothing reached main");

        // The own window's `list` is the shell's list, read here: main is not asked.
        let listed = profiles_list(&caller(Some(5), None, None, None))
            .await
            .unwrap();
        assert_eq!(listed[0]["id"], WORK);
        assert_eq!(listed[1]["deleting"], true);
        // A checked request is rebuilt from its own fields.
        assert_eq!(
            profiles_checked(
                &caller(Some(5), None, None, None),
                &[
                    json!({"action": "create", "name": " Work "}),
                    json!("extra")
                ],
            )
            .unwrap(),
            json!({"action": "create", "name": "Work"})
        );
        assert!(frames.try_recv().is_err(), "nothing reached main");

        // Main's only part in a profile deletion is dropping its tabs, including unloaded ones.
        let closed = tokio::spawn(close_profile_tabs(
            caller(Some(5), None, None, None),
            json!(WORK),
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "closeProfileTabs");
        assert_eq!(parsed["data"]["args"]["args"], json!([WORK]));
        apply_answer(&port, parsed["data"]["ask"].as_u64().unwrap(), Ok("null"));
        assert_eq!(closed.await.unwrap().unwrap(), None);

        // A paired page's tab without a profile, and the own window's profile tab, reach main: the profile as its
        // `PreviewProfileRef`.
        for (channel, who, request, forwarded) in [
            (
                "command",
                caller(None, Some("9"), None, None),
                json!({"action": "newTab"}),
                json!({"action": "newTab"}),
            ),
            (
                "command",
                caller(Some(5), None, None, None),
                json!({"action": "newTab", "profile": WORK, "url": "https://example.com/"}),
                json!({"action": "newTab", "profile": {"id": WORK, "name": "Work"}, "url": "https://example.com/"}),
            ),
        ] {
            let asked = tokio::spawn(ipc_command(who, vec![request]));
            let frame = frames.recv().await.unwrap();
            let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
            assert_eq!(parsed["data"]["method"], channel);
            assert_eq!(parsed["data"]["args"]["args"], json!([forwarded]));
            apply_answer(&port, parsed["data"]["ask"].as_u64().unwrap(), Ok("{}"));
            assert_eq!(asked.await.unwrap().unwrap(), Some(json!({})));
        }

        PREVIEW_HOST_PORT.replace(None);
    }
}
