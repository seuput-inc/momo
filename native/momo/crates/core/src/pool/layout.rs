//! A saved tab layout read back (was `src/main/tab-layout.ts`'s `sanitizePersistedTabLayout(s)`; unit 9e): what a
//! window's tabs come back as at launch, and a paired device's window's (`web/web-tab-layouts.ts`). A hub instance of
//! kind `layout`, which holds nothing: each call checks one value.
//!
//! The folder, session file and content checks are the core's own reads (`Disk`), or, when main's caller handed its
//! own checks (tests), questions to main (`Asked`). Whether a session was deleted is the core's tombstone record
//! (`sessions::deleted`).
//!
//! `layouts_to_save` is the other way (was `src/main/saved-layouts.ts`'s `layoutsToSave`): whether main rewrites the saved
//! desktop session (prefs `tabLayouts`) from the live windows' layouts.

use std::collections::HashSet;
use std::io::Read;

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::{Map, Value, json};

use super::split::{
    as_split_layout, map_split_leaves, read_remembered_splits, read_split_node, split_tab_ids,
};
use crate::agentctl::journal::send_outbox::SendOutbox;
use crate::fs::order::js_trim;
use crate::hub::{self, Kind, Out, Outcome};
use crate::json::utf16_prefix;
use crate::server::Fault;
use crate::wsl_copy::reference::parse_ref;

pub const KIND: Kind = Kind {
    name: "layout",
    open,
    call,
    close,
};

const TAB_LAYOUT_VERSION: f64 = 1.0;
/// A persisted title is display data only: bound so prefs cannot grow.
const MAX_PERSISTED_TITLE: usize = 120;
const MAX_FORMER_TAB_IDS: usize = 8;
/// A session file larger than this counts as having content without being read.
const CONTENT_READ_LIMIT: u64 = 128 * 1024;

thread_local! {
    static OUTS: std::cell::RefCell<std::collections::HashMap<u64, Out>> = std::cell::RefCell::default();
}

fn open(id: u64, _opts: &RawValue, out: Out) -> Result<(), Fault> {
    OUTS.with(|outs| outs.borrow_mut().insert(id, out));
    Ok(())
}

fn close(id: u64) {
    OUTS.with(|outs| outs.borrow_mut().remove(&id));
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SanitizeParams {
    bots: Option<crate::agentctl::journal::bots::BotStorage>,
    value: Value,
    /// Main's caller handed its own path checks: each one is asked.
    #[serde(default)]
    asked: bool,
    /// The value may be an array of layouts (`sanitizePersistedTabLayouts`).
    #[serde(default)]
    many: bool,
}

#[derive(Serialize, Debug, PartialEq)]
struct Drop {
    reason: &'static str,
    cwd: String,
    #[serde(rename = "sessionPath", skip_serializing_if = "Option::is_none")]
    session_path: Option<String>,
}

#[derive(Serialize)]
struct Sanitized {
    /// One layout (or null), or with `many` every kept one.
    layout: Value,
    drops: Vec<Drop>,
}

/// The layouts to store, or None to leave the store as it is.
/// - No live window means the app is quitting or idle in the dock, not that the session was abandoned.
/// - The prefs store rewrites and fsyncs the whole file on every set, and this runs on every tab change: write only
///   what changed, compared as stored (keys in their order, as `JSON.stringify` compared them).
pub(super) fn layouts_to_save(live: Vec<Value>, stored: &Value) -> Option<Vec<Value>> {
    if live.is_empty() {
        return None;
    }
    let same = serde_json::to_string(stored).ok() == serde_json::to_string(&live).ok();
    (!same).then_some(live)
}

fn call(id: u64, method: &str, params: &RawValue) -> Outcome {
    if method != "sanitize" {
        return Outcome::fault("no_method", method.to_string());
    }
    let params: SanitizeParams = match hub::params(params) {
        Ok(params) => params,
        Err(fault) => return Outcome::Now(Err(fault)),
    };
    let Some(out) = OUTS.with(|outs| outs.borrow().get(&id).copied()) else {
        return Outcome::fault("no_instance", format!("No instance {id}"));
    };
    Outcome::Later(Box::pin(async move {
        let checks = Checks {
            out: Some(out),
            sends: None,
            asked: params.asked,
            bots: params.bots.and_then(|b| b.load()),
        };
        let mut drops = Vec::new();
        let layout = if params.many {
            let candidates = match &params.value {
                Value::Array(items) => items.clone(),
                other => vec![other.clone()],
            };
            let mut kept = Vec::new();
            for candidate in &candidates {
                if let Some(layout) = sanitize(candidate, &checks, &mut drops).await? {
                    kept.push(layout);
                }
            }
            Value::Array(kept)
        } else {
            sanitize(&params.value, &checks, &mut drops)
                .await?
                .unwrap_or(Value::Null)
        };
        hub::to_value(&Sanitized { layout, drops })
    }))
}

/// The saved desktop session as a new window restores it (`readSavedTabLayouts` of main's `spawnWindow`): the
/// layouts of `tabLayouts`, else the single pre-multi-window `tabLayout`, each sanitized with this disk's checks.
pub(super) async fn saved_layouts(
    layouts: &Value,
    single: &Value,
    bots: Option<crate::agentctl::journal::bots::BotStorage>,
) -> Result<Vec<Value>, Fault> {
    let control = crate::agentctl::service::instance(super::desktop_control::PORT).ok();
    let checks = Checks {
        out: None,
        sends: control.as_ref().and_then(|ctl| ctl.send_outbox.as_ref()),
        asked: false,
        bots: bots.and_then(|b| b.load()),
    };
    let mut drops = Vec::new();
    for value in [layouts, single] {
        let candidates = match value {
            Value::Array(items) => items.clone(),
            other => vec![other.clone()],
        };
        let mut kept = Vec::new();
        for candidate in &candidates {
            if let Some(layout) = sanitize(candidate, &checks, &mut drops).await? {
                kept.push(layout);
            }
        }
        if !kept.is_empty() {
            return Ok(kept);
        }
    }
    Ok(Vec::new())
}

/// Where the path checks are answered.
struct Checks<'a> {
    bots: Option<crate::agentctl::journal::bots::BotFolders>,
    sends: Option<&'a SendOutbox>,
    /// Main's instance, which answers its caller's checks; none for the pool's own read ([`saved_layouts`]).
    out: Option<Out>,
    asked: bool,
}

impl Checks<'_> {
    fn out(&self) -> Result<&Out, Fault> {
        self.out
            .as_ref()
            .ok_or_else(|| Fault::new("no_instance", "No caller answers these path checks"))
    }

    async fn ask_bool(&self, q: &str, payload: Value) -> Result<bool, Fault> {
        Ok(self
            .out()?
            .ask(q, &payload)
            .await?
            .as_bool()
            .unwrap_or(false))
    }

    async fn directory_exists(&self, path: &str) -> Result<bool, Fault> {
        if self.asked {
            return self
                .ask_bool("directoryExists", json!({"path": path}))
                .await;
        }
        Ok(std::fs::metadata(path).is_ok_and(|meta| meta.is_dir()))
    }

    async fn file_exists(&self, path: &str) -> Result<bool, Fault> {
        if self.asked {
            return self.ask_bool("fileExists", json!({"path": path})).await;
        }
        Ok(std::fs::metadata(path).is_ok_and(|meta| meta.is_file()))
    }

    /// `None`: the caller's checks have no content probe (the TypeScript's optional `sessionHasContent`).
    async fn session_has_content(&self, path: &str) -> Result<Option<bool>, Fault> {
        if self.asked {
            let answer = self
                .out()?
                .ask("sessionHasContent", &json!({"path": path}))
                .await?;
            return Ok(answer.as_bool());
        }
        Ok(Some(disk_session_has_content(path)))
    }

    /// `backend`: a Provider CLI / Direct API tab's backend, whose native session id another backend may share.
    async fn deleted(
        &self,
        path: &str,
        device: Option<&str>,
        backend: Option<crate::agent::BackendId>,
    ) -> Result<bool, Fault> {
        Ok(crate::sessions::deleted::has_of(path, device, backend))
    }
}

/// Whether a session file holds a message: empty sessions are small, so a large one counts without being read; a line
/// that is no JSON is no evidence it is empty, nor is a file that cannot be read.
fn disk_session_has_content(path: &str) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return true;
    };
    if meta.len() > CONTENT_READ_LIMIT {
        return true;
    }
    let mut bytes = Vec::new();
    if std::fs::File::open(path)
        .and_then(|mut file| file.read_to_end(&mut bytes))
        .is_err()
    {
        return true;
    }
    has_message(&String::from_utf8_lossy(&bytes))
}

fn has_message(text: &str) -> bool {
    for line in text.split('\n') {
        if js_trim(line).is_empty() {
            continue;
        }
        match serde_json::from_str::<Value>(&crate::json::whole_surrogates(line)) {
            Ok(value) => {
                if value.get("type").and_then(Value::as_str) == Some("message") {
                    return true;
                }
            }
            Err(_) => return true,
        }
    }
    false
}

fn non_empty_string(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str()?;
    (!js_trim(text).is_empty()).then(|| text.to_string())
}

/// The ids an earlier launch gave a tab: `/^[\w:-]{1,64}$/`.
fn former_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || byte == b'_' || byte == b':' || byte == b'-'
        })
}

/// A worktree binding saved before `path` existed is dropped: the tab's saved cwd follows session switches, so it
/// cannot stand in for the checkout the close prompt would remove with `--force`. The worktree itself stays on disk.
pub(super) fn parse_worktree(value: Option<&Value>) -> Option<Value> {
    let object = value?.as_object()?;
    let name = non_empty_string(object.get("name"))?;
    let branch = non_empty_string(object.get("branch"))?;
    let base_cwd = non_empty_string(object.get("baseCwd"))?;
    let path = non_empty_string(object.get("path"))?;
    let mut tree = json!({"name": name, "branch": branch, "baseCwd": base_cwd, "path": path});
    if object.get("setupPending") == Some(&Value::Bool(true)) {
        tree["setupPending"] = Value::Bool(true);
    }
    Some(tree)
}

pub(super) fn parse_bindings(
    candidate: &Map<String, Value>,
    session_path: Option<&str>,
    device: Option<&str>,
) -> Map<String, Value> {
    let mut descriptor = Map::new();
    if let Some(worktree) = parse_worktree(candidate.get("worktree")) {
        descriptor.insert("worktree".into(), worktree);
    }
    // A path is only a key to match against another tab's session file; it is never opened from here.
    if let Some(opened_by) = non_empty_string(candidate.get("openedBy"))
        && (Some(opened_by.as_str()) != session_path
            || non_empty_string(candidate.get("openedByDevice")).as_deref() != device)
    {
        descriptor.insert("openedBy".into(), Value::from(opened_by));
        if let Some(device) = non_empty_string(candidate.get("openedByDevice")) {
            descriptor.insert("openedByDevice".into(), Value::from(device));
        }
    }
    let former: Vec<Value> = candidate
        .get("formerIds")
        .and_then(Value::as_array)
        .map(|ids| {
            ids.iter()
                .filter_map(Value::as_str)
                .filter(|id| former_id(id))
                .take(MAX_FORMER_TAB_IDS)
                .map(Value::from)
                .collect()
        })
        .unwrap_or_default();
    if !former.is_empty() {
        descriptor.insert("formerIds".into(), Value::Array(former));
    }
    descriptor
}

pub(super) fn owed_open(
    sends: Option<&SendOutbox>,
    saved: &Map<String, Value>,
    path: &str,
) -> bool {
    path.ends_with(".jsonl")
        && saved.get("agentOpened") == Some(&Value::Bool(true))
        && non_empty_string(saved.get("openedByDevice")).is_none()
        && non_empty_string(saved.get("openedBy")).is_some_and(|parent| {
            parent != path && sends.is_some_and(|outbox| outbox.opened_worker(&parent, None, path))
        })
}

/// `sanitizePersistedTabLayout`: the layout stored at launch, validated before it reaches a sidecar. Missing folders
/// are dropped; a deleted session's tab is dropped; a session file missing without a tombstone becomes a fresh tab in
/// its folder unless that would start another ordinary bot chat. A remote descriptor
/// (`device`) skips both disk checks: its paths live on the host.
async fn sanitize(
    value: &Value,
    checks: &Checks<'_>,
    drops: &mut Vec<Drop>,
) -> Result<Option<Value>, Fault> {
    let Some(object) = value.as_object() else {
        return Ok(None);
    };
    if object.get("version").and_then(Value::as_f64) != Some(TAB_LAYOUT_VERSION) {
        return Ok(None);
    }
    let Some(tabs) = object.get("tabs").and_then(Value::as_array) else {
        return Ok(None);
    };
    let requested_active = object
        .get("activeIndex")
        .and_then(Value::as_f64)
        .filter(|index| index.fract() == 0.0 && *index >= 0.0)
        .unwrap_or(0.0);
    let mut retained: Vec<(Map<String, Value>, usize)> = Vec::new();
    let mut session_keys: HashSet<String> = HashSet::new();

    for (source_index, tab) in tabs.iter().enumerate() {
        let Some(candidate) = tab.as_object() else {
            continue;
        };
        let cwd = non_empty_string(candidate.get("cwd"));
        let kind = candidate
            .get("kind")
            .and_then(Value::as_str)
            .filter(|kind| *kind == "agent" || *kind == "chat");
        let device = non_empty_string(candidate.get("device"));
        let (Some(cwd), Some(kind)) = (cwd, kind) else {
            continue;
        };
        let stored = non_empty_string(candidate.get("sessionPath"));
        let backend = candidate
            .get("backend")
            .and_then(|v| serde_json::from_value::<crate::agent::BackendId>(v.clone()).ok())
            .filter(|b| *b != crate::agent::BackendId::Omp);
        let resume_handle = candidate
            .get("resumeHandle")
            .and_then(|v| serde_json::from_value::<crate::agent::ResumeHandle>(v.clone()).ok());
        // An offline host reference or non-OMP backend native session ID is not a local `.jsonl` file path.
        let host_reference = stored.as_deref().is_some_and(|s| parse_ref(s).is_some());
        let non_omp_session = backend.is_some();
        let drop = |reason: &'static str| Drop {
            reason,
            cwd: cwd.clone(),
            session_path: stored.clone(),
        };
        let stamp = candidate
            .get("botChatId")
            .or_else(|| candidate.get("botId"))
            .and_then(Value::as_str);
        let stamp = if device.is_none()
            && let Some(bots) = &checks.bots
        {
            match bots.owner(&cwd, stored.as_deref(), stamp) {
                Some(None) => {
                    drops.push(drop("deleted"));
                    continue;
                }
                owner => stamp.and(owner.flatten()),
            }
        } else {
            stamp
        };
        if device.is_none() && !host_reference && !checks.directory_exists(&cwd).await? {
            drops.push(drop("folder"));
            continue;
        }
        // A deleted session's tab is gone with it: never a fresh tab in its folder, which is kept only for a file that
        // is missing without having been deleted (a session never written).
        if let Some(stored) = &stored
            && checks.deleted(stored, device.as_deref(), backend).await?
        {
            drops.push(drop("deleted"));
            continue;
        }
        let session_path = match &stored {
            Some(stored)
                if device.is_some()
                    || host_reference
                    || non_omp_session
                    || checks.file_exists(stored).await?
                    // An open can be waiting for setup before stock ever writes a
                    // journal. Keep its route until stock supplies the real path.
                    || owed_open(checks.sends, candidate, stored) =>
            {
                Some(stored.clone())
            }
            _ => None,
        };
        // Discard an old empty bot tab before creating its window. A missing journal
        // can also leave a tab without a session, even when no bot stamp was saved.
        let agent_opened = candidate.get("agentOpened") == Some(&Value::Bool(true));
        if session_path.is_none()
            && device.is_none()
            && !agent_opened
            && checks
                .bots
                .as_ref()
                .is_some_and(|bots| bots.owner(&cwd, None, None).flatten().is_some())
        {
            drops.push(drop("bot_home_only"));
            continue;
        }
        if stored.is_some() && session_path.is_none() {
            drops.push(drop("fresh"));
        }
        // The same path on two machines is two files (F-OWN keys device + path too).
        if let Some(path) = &session_path {
            let key = format!("{}\u{0}{path}", device.as_deref().unwrap_or(""));
            if !session_keys.insert(key) {
                drops.push(drop("duplicate"));
                continue;
            }
        }

        let mut descriptor = Map::new();
        descriptor.insert("cwd".into(), Value::from(cwd.clone()));
        if let Some(stamp) = stamp {
            descriptor.insert("botChatId".into(), Value::from(stamp));
        }
        descriptor.insert("kind".into(), Value::from(kind));
        if let Some(path) = &session_path {
            descriptor.insert("sessionPath".into(), Value::from(path.clone()));
        } else if device.is_none()
            && let Some(tag) = candidate.get("wslTabTag").and_then(Value::as_str)
            && crate::wsl_copy::reference::valid_key(tag)
        {
            descriptor.insert("wslTabTag".into(), Value::from(tag));
        }
        if let Some(device) = &device {
            descriptor.insert("device".into(), Value::from(device.clone()));
        }
        if let Some(backend) = backend
            && let Ok(value) = serde_json::to_value(backend)
        {
            descriptor.insert("backend".into(), value);
        }
        if let Some(account_id) = non_empty_string(candidate.get("accountId"))
            && crate::accounts::validate_safe_segment(&account_id).is_ok()
        {
            descriptor.insert("accountId".into(), Value::from(account_id));
        }
        if let Some(model_id) = super::selection::saved_model(tab) {
            descriptor.insert("modelId".into(), Value::from(model_id));
        }
        if descriptor.contains_key("modelId")
            && let Some(sub_provider) = non_empty_string(candidate.get("subProvider"))
        {
            descriptor.insert("subProvider".into(), Value::from(sub_provider));
        }
        if let Some(handle) = resume_handle
            && let Ok(value) = serde_json::to_value(handle)
        {
            descriptor.insert("resumeHandle".into(), value);
        }
        let legacy_empty_startup_chat = !candidate.contains_key("placeholder")
            && source_index == 0
            && kind == "chat"
            && device.is_none()
            && !host_reference
            && match &session_path {
                None => true,
                Some(path) => checks.session_has_content(path).await? == Some(false),
            };
        if candidate.get("placeholder") == Some(&Value::Bool(true)) || legacy_empty_startup_chat {
            descriptor.insert("placeholder".into(), Value::Bool(true));
        }
        if let Some(title) = non_empty_string(candidate.get("title")) {
            descriptor.insert(
                "title".into(),
                Value::from(utf16_prefix(&title, MAX_PERSISTED_TITLE)),
            );
            // Who set a tab of another backend's title (`windows::acquire` hands both to its lane): a name typed
            // before the first message has no handle to carry it, so without this a restart would let the first
            // automatic title replace it.
            if let Some(source @ ("user" | "auto")) =
                candidate.get("titleSource").and_then(Value::as_str)
            {
                descriptor.insert("titleSource".into(), Value::from(source));
            }
        }
        if agent_opened {
            descriptor.insert("agentOpened".into(), Value::Bool(true));
        }
        if candidate.get("background") == Some(&Value::Bool(true)) {
            descriptor.insert("background".into(), Value::Bool(true));
        }
        descriptor.extend(parse_bindings(
            candidate,
            session_path.as_deref(),
            device.as_deref(),
        ));
        retained.push((descriptor, source_index));
    }

    // Startup placeholders are disposable. Never restore the legacy empty startup chat after Work mode became the
    // default full-agent surface.
    let effective: Vec<&(Map<String, Value>, usize)> = retained
        .iter()
        .filter(|(descriptor, _)| descriptor.get("placeholder") != Some(&Value::Bool(true)))
        .collect();
    if effective.is_empty() {
        return Ok(None);
    }
    let index_of_source = |source: f64| {
        effective
            .iter()
            .position(|(_, index)| *index as f64 == source)
    };
    // A disposable start tab can precede a background Home. Prefer the next ordinary tab.
    let selectable = |tab: &Map<String, Value>| {
        tab.get("background") != Some(&Value::Bool(true))
            && tab.get("agentOpened") != Some(&Value::Bool(true))
    };
    let mut active_index = index_of_source(requested_active)
        .or_else(|| {
            effective
                .iter()
                .position(|(tab, index)| *index as f64 > requested_active && selectable(tab))
        })
        .or_else(|| effective.iter().rposition(|(tab, _)| selectable(tab)))
        .unwrap_or(effective.len() - 1);

    let mut split: Option<Value> = None;
    if let Some(raw) = object.get("split").and_then(Value::as_object) {
        let migrated = if raw.contains_key("firstIndex") && raw.contains_key("secondIndex") {
            json!({
                "axis": raw.get("axis"),
                "ratio": raw.get("ratio"),
                "first": {"tabId": js_string(raw.get("firstIndex"))},
                "second": {"tabId": js_string(raw.get("secondIndex"))},
            })
        } else {
            Value::Object(raw.clone())
        };
        if let Some(parsed) = read_split_node(&migrated, 0) {
            let layout = as_split_layout(map_split_leaves(&parsed, &mut |source| {
                index_of_source(js_number(source)).map(|index| index.to_string())
            }));
            if let Some(layout) = &layout {
                let ids = layout.tab_ids();
                if !ids.contains(&active_index.to_string())
                    && let Some(first) = ids.first()
                {
                    active_index = first.parse().unwrap_or(active_index);
                }
            }
            split = layout.map(|layout| layout.to_value());
        }
    }
    // What is on screen (the visible split, else the active tab alone) is not also remembered.
    let mut claimed: HashSet<String> = match &split {
        Some(value) => read_split_node(value, 0)
            .map(|node| split_tab_ids(&node))
            .unwrap_or_default()
            .into_iter()
            .collect(),
        None => [active_index.to_string()].into_iter().collect(),
    };
    let splits = read_remembered_splits(
        object.get("splits").unwrap_or(&Value::Null),
        &mut |source| index_of_source(js_number(source)).map(|index| index.to_string()),
        &mut claimed,
    );

    let mut layout = Map::new();
    layout.insert("version".into(), Value::from(1));
    layout.insert(
        "tabs".into(),
        Value::Array(
            effective
                .iter()
                .map(|(descriptor, _)| Value::Object(descriptor.clone()))
                .collect(),
        ),
    );
    layout.insert("activeIndex".into(), Value::from(active_index));
    if let Some(split) = split {
        layout.insert("split".into(), split);
    }
    if !splits.is_empty() {
        layout.insert(
            "splits".into(),
            Value::Array(splits.iter().map(|split| split.to_value()).collect()),
        );
    }
    Ok(Some(Value::Object(layout)))
}

/// `String(value)` for what a legacy split stored as an index (a number, or anything else).
fn js_string(value: Option<&Value>) -> String {
    match value {
        None => "undefined".into(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) => "null".into(),
        Some(Value::Bool(flag)) => flag.to_string(),
        Some(Value::Number(number)) => match number.as_f64() {
            Some(float) if float.fract() == 0.0 && float.abs() < 1e21 => format!("{float:.0}"),
            _ => number.to_string(),
        },
        Some(other) => other.to_string(),
    }
}

/// `Number(text)` for a stored leaf: an index, or NaN (which no index equals).
fn js_number(text: &str) -> f64 {
    let trimmed = js_trim(text);
    if trimmed.is_empty() {
        return 0.0;
    }
    trimmed.parse::<f64>().unwrap_or(f64::NAN)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved(cwds: &[&str]) -> Value {
        let tabs: Vec<Value> = cwds
            .iter()
            .map(|cwd| json!({"cwd": cwd, "kind": "agent"}))
            .collect();
        json!({"version": 1, "activeIndex": 0, "tabs": tabs})
    }

    #[test]
    fn saves_the_live_windows_only_when_they_differ_from_what_is_stored() {
        // Written when they differ; a window the user closed stays out of the saved session.
        let live = vec![saved(&["/a", "/b"]), saved(&["/c"])];
        assert_eq!(
            layouts_to_save(live.clone(), &json!([saved(&["/a"])])),
            Some(live)
        );
        let stored = json!([saved(&["/a"]), saved(&["/b"])]);
        assert_eq!(
            layouts_to_save(vec![saved(&["/a"])], &stored),
            Some(vec![saved(&["/a"])])
        );
        // Nothing stored yet (main sends null): written.
        assert_eq!(
            layouts_to_save(vec![saved(&["/a"])], &Value::Null),
            Some(vec![saved(&["/a"])])
        );
        // The same layouts, or no window left: nothing.
        let live = vec![saved(&["/a"])];
        assert_eq!(layouts_to_save(live.clone(), &json!(live)), None);
        assert_eq!(layouts_to_save(Vec::new(), &json!(live)), None);
        // Keys in another order were stored by another writer: rewritten, as `JSON.stringify` compared them.
        let reordered =
            json!([{"activeIndex": 0, "version": 1, "tabs": [{"cwd": "/a", "kind": "agent"}]}]);
        assert!(layouts_to_save(live, &reordered).is_some());
    }

    #[test]
    fn reads_session_content_as_the_typescript_did() {
        assert!(!has_message(""));
        assert!(!has_message("\n  \n"));
        assert!(!has_message("{\"type\":\"session\"}\n"));
        assert!(has_message(
            "{\"type\":\"session\"}\n{\"type\":\"message\"}"
        ));
        assert!(has_message("not json"));
        assert!(!has_message("{\"type\":\"session\",\"x\":\"\\ud800\"}"));
    }

    #[test]
    fn worker_bindings_never_restore_checkout_ownership_or_unvalidated_fields() {
        let tree = json!({"name":"child","branch":"feature","baseCwd":"/repo",
            "path":"/work","setupPending":true});
        let mut input = json!({"worktree":tree,"openedBy":"self","formerIds":["prior","bad id"],
            "botChatId":"spoof","accountId":"spoof","ownsWorktree":true});
        input["worktree"]["lifecycle"] = json!(true);
        let restored = parse_bindings(input.as_object().unwrap(), Some("self"), None);
        assert_eq!(
            Value::Object(restored),
            json!({"worktree":tree,"formerIds":["prior"]})
        );
    }

    #[tokio::test]
    async fn sanitize_drops_only_fresh_local_bot_chats_before_creating_a_window() {
        let dir = tempfile::tempdir().unwrap();
        let bot = dir.path().join("ada");
        std::fs::create_dir(&bot).unwrap();
        let home = bot.join("home.jsonl");
        std::fs::write(&home, "history").unwrap();
        let file = dir.path().join("bots.json");
        std::fs::write(
            &file,
            json!([{"id":"ada","folder":bot,"home":home}]).to_string(),
        )
        .unwrap();
        let bots: crate::agentctl::journal::bots::BotStorage =
            serde_json::from_value(json!({"root":dir.path().join("bots"),"file":file})).unwrap();
        let checks = Checks {
            sends: None,
            out: None,
            asked: false,
            bots: bots.load(),
        };
        let mut layout = json!({"version":1,"activeIndex":1,"tabs":[
            {"cwd":bot,"kind":"agent"},
            {"cwd":bot,"kind":"agent","botChatId":"ada","sessionPath":bot.join("missing.jsonl")}
        ]});
        let mut drops = Vec::new();
        assert!(
            sanitize(&layout, &checks, &mut drops)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(drops.len(), 2);
        assert!(drops.iter().all(|drop| drop.reason == "bot_home_only"));

        let kept = json!([
            {"cwd":bot,"kind":"agent","sessionPath":home},
            {"cwd":bot,"kind":"agent","agentOpened":true,"openedBy":"parent"},
            {"cwd":bot,"kind":"agent","device":"peer"},
            {"cwd":dir.path(),"kind":"agent"}
        ]);
        layout["tabs"]
            .as_array_mut()
            .unwrap()
            .extend_from_slice(kept.as_array().unwrap());
        let restored = sanitize(&layout, &checks, &mut Vec::new())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(restored["tabs"], kept);
        assert_eq!(restored["activeIndex"], 0);
    }

    #[tokio::test]
    async fn only_a_worker_with_its_own_queued_open_keeps_an_unwritten_address() {
        use crate::agentctl::journal::send_outbox::OutboxSend;
        let folder = tempfile::tempdir().unwrap();
        let path = folder
            .path()
            .join("unwritten.jsonl")
            .to_string_lossy()
            .into_owned();
        let mut layout = saved(&[folder.path().to_str().unwrap()]);
        layout["tabs"][0]["sessionPath"] = json!(path);
        layout["tabs"][0]["openedBy"] = json!("parent");
        layout["tabs"][0]["agentOpened"] = json!(true);
        let sends = SendOutbox::with_clock(None, std::sync::Arc::new(|| 44.0));
        let mut entry = OutboxSend::new(
            "d1".into(),
            Some(1),
            path.clone(),
            None,
            "parent".into(),
            "start".into(),
            "start".into(),
            42.0,
        );
        entry.before.push(json!({"type":"agent_control_worker"}));
        sends.try_keep(entry).unwrap();
        let checks = Checks {
            sends: Some(&sends),
            out: None,
            asked: false,
            bots: None,
        };
        let restored = sanitize(&layout, &checks, &mut Vec::new())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(restored["tabs"][0]["sessionPath"], path);
        layout["tabs"][0]["openedBy"] = json!("other");
        let fresh = sanitize(&layout, &checks, &mut Vec::new())
            .await
            .unwrap()
            .unwrap();
        assert!(fresh["tabs"][0].get("sessionPath").is_none());
    }

    #[test]
    fn keeps_former_ids_as_the_pattern_did() {
        assert!(former_id("abc:1-_"));
        assert!(!former_id(""));
        assert!(!former_id(&"a".repeat(65)));
        assert!(!former_id("a b"));
        assert!(!former_id("é"));
    }

    #[test]
    fn reads_a_legacy_index_as_javascript_spells_it() {
        assert_eq!(js_string(Some(&json!(1))), "1");
        assert_eq!(js_string(Some(&json!(1.0))), "1");
        assert_eq!(js_string(Some(&json!("2"))), "2");
        assert_eq!(js_number(" 2 "), 2.0);
        assert_eq!(js_number(""), 0.0);
        assert!(js_number("x").is_nan());
    }

    #[tokio::test]
    async fn background_sessions_survive_layout_cleanup_without_becoming_workers() {
        let dir = tempfile::tempdir().unwrap();
        let checks = Checks {
            sends: None,
            out: None,
            asked: false,
            bots: None,
        };
        let layout = json!({"version":1,"tabs":[
            {"cwd":dir.path(),"kind":"agent","placeholder":true},
            {"cwd":dir.path(),"kind":"agent","background":true},
            {"cwd":dir.path(),"kind":"agent"}
        ],"activeIndex":0});
        let restored = sanitize(&layout, &checks, &mut Vec::new())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(restored["tabs"][0]["background"], true);
        assert!(restored["tabs"][0]["agentOpened"].is_null());
        assert!(restored["tabs"][1]["background"].is_null());
        assert_eq!(restored["activeIndex"], 1);
    }

    #[tokio::test]
    async fn legacy_compatible_tab_drops_only_placeholder_routes() {
        let dir = tempfile::tempdir().unwrap();
        let checks = Checks {
            sends: None,
            out: None,
            asked: false,
            bots: None,
        };
        for model in [
            "default",
            "Default Model",
            "@DEFAULT",
            "기본값",
            "google/@DEFAULT",
            "Default (v2) Pro",
        ] {
            let layout = json!({"version":1,"tabs":[{"cwd":dir.path(),"kind":"agent",
                "backend":{"kind":"direct_api","provider":"open_ai_compatible"},
                "accountId":"api","modelId":model,"subProvider":"provider"}]});
            let restored = sanitize(&layout, &checks, &mut Vec::new())
                .await
                .unwrap()
                .unwrap();
            let tab = &restored["tabs"][0];
            assert_eq!(tab["accountId"], "api");
            if model == "Default (v2) Pro" {
                assert_eq!(tab["modelId"], model);
                assert_eq!(tab["subProvider"], "provider");
            } else {
                assert!(tab.get("modelId").is_none() && tab.get("subProvider").is_none());
            }
        }
    }

    #[tokio::test]
    async fn sanitize_preserves_account_id_model_id_and_sub_provider() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

        let dir = tempfile::tempdir().unwrap();
        let (client, server_io) = tokio::io::duplex(1 << 16);
        let (server_read, server_write) = tokio::io::split(server_io);
        let server = tokio::spawn(crate::hub::serve_conn(server_read, server_write, None));
        let (client_read, mut client_write) = tokio::io::split(client);
        let mut lines = tokio::io::BufReader::new(client_read);

        let frames = [
            json!({ "id": 1, "method": "hub.open", "params": { "id": 910_001, "kind": "layout", "opts": {} } }),
            json!({
                "id": 2,
                "method": "hub.call",
                "params": {
                    "to": 910_001,
                    "method": "sanitize",
                    "params": {
                        "value": {
                            "version": 1,
                            "activeIndex": 0,
                            "tabs": [{
                                "cwd": dir.path().to_string_lossy(),
                                "kind": "agent",
                                "backend": { "kind": "direct_api", "provider": "open_router" },
                                "accountId": "acc_or_work",
                                "modelId": "anthropic/claude-sonnet-4-6",
                                "subProvider": "anthropic"
                            }]
                        }
                    }
                }
            }),
        ];
        for frame in frames {
            client_write
                .write_all(format!("{frame}\n").as_bytes())
                .await
                .unwrap();
        }
        client_write.shutdown().await.unwrap();

        let mut answers = std::collections::HashMap::new();
        let mut line = String::new();
        while lines.read_line(&mut line).await.unwrap() > 0 {
            let frame: Value = serde_json::from_str(&line).unwrap();
            if let Some(id) = frame.get("id").and_then(Value::as_u64) {
                answers.insert(id, frame);
            }
            line.clear();
        }
        server.await.unwrap();

        assert_eq!(
            answers[&1]["ok"], true,
            "hub.open failed: {:?}",
            answers[&1]
        );
        assert_eq!(
            answers[&2]["ok"], true,
            "hub.call failed: {:?}",
            answers[&2]
        );
        let tab = &answers[&2]["result"]["layout"]["tabs"][0];
        assert_eq!(tab["accountId"], "acc_or_work");
        assert_eq!(tab["modelId"], "anthropic/claude-sonnet-4-6");
        assert_eq!(tab["subProvider"], "anthropic");
    }
}
