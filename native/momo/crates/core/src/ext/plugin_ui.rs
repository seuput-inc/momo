//! Plugin UI contributions: the side-panel views and file editors a plugin declares in its manifest's `gui` key
//! (`gui.panels`, `gui.editors`), and the person's consent to each. Nothing a plugin declares mounts until the person
//! approved exactly what it asks for; the rules live here so every window, the paired page and a relaunch read the
//! same answer.
//!
//! - **Declaration** (untrusted JSON, read by the bridge from the plugins the runtime would load): a panel is
//!   `{id, title, surface}` (`surface`: an A2UI v1.0 message list, `.json`, drawn by the renderer's catalog-only A2UI
//!   views); an editor is `{id, title, surface, patterns, permissions?}` (`surface`: an `.html` page the renderer runs
//!   in a script-only sandboxed frame with no network; `patterns`: file-name globs such as `*.csvx`; `permissions`:
//!   `edit`, to hand edited text back to the host's Save). Anything malformed, a surface outside the plugin's folder
//!   (`..`, an absolute path, a symlink that leaves it), a built-in panel id or an id used twice is `invalid` and never
//!   mounts.
//! - **Consent** (`<userData>/plugin-ui-consent.json`, 0600, through `write_kept`): per plugin and contribution the
//!   person's decision with the fingerprint it was made on (kind, patterns, permissions, whether a pattern matches
//!   every file). A declaration within an approved fingerprint is `approved`; one that grew past it (an update adding a
//!   pattern or a permission, a pattern widened to every file, a panel turned editor) is `held` with what grew, and
//!   stays unmounted until approved again; one within a declined fingerprint stays `declined`; anything else is
//!   `pending`. A pattern that matches every file needs its own acknowledgement on approval.
//! - **Removal**: a resolve that names the installed plugins forgets the consent of every plugin no longer installed,
//!   and `forget` drops one at once; nothing of it is kept aside.
//! - **Surfaces** are read only through `surface`, which resolves the declaration again and answers only an approved
//!   one, so a window holding a stale list can never load what was not consented.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::disk::saves::{waiting_content, write_kept};
use crate::server::{Fault, Registry, Reply};

pub const STORE_FILE: &str = "plugin-ui-consent.json";
/// A surface larger than this is refused: the A2UI cap (`docs/design/a2ui.md` §4) for both kinds.
pub const SURFACE_MAX_BYTES: u64 = 256 * 1024;
/// Contributions one plugin may declare, panels and editors together.
pub const MAX_CONTRIBUTIONS: usize = 16;
/// Patterns one editor may declare.
pub const MAX_PATTERNS: usize = 16;
/// What an editor may ask for beyond reading the open file's text.
pub const PERMISSIONS: [&str; 1] = ["edit"];
/// The side panel's own views and view sheets (`stores/ui.ts`): a plugin contribution never takes one of these ids.
pub const BUILTIN_VIEW_IDS: [&str; 15] = [
    "terminal",
    "diff",
    "preview",
    "files",
    "agents",
    "checks",
    "bot-home",
    "bot-connectors",
    "bot-chats",
    "subagent",
    "plugin",
    "jobs",
    "logs",
    "tree",
    "work",
];

/// One enabled plugin as the bridge reads it: its package name, version, folder and raw `gui` manifest key.
#[derive(Clone, Debug, Deserialize)]
pub struct Plugin {
    pub id: String,
    #[serde(default)]
    pub version: String,
    pub root: String,
    #[serde(default)]
    pub gui: Value,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Panel,
    Editor,
}

impl Kind {
    fn surface_extensions(self) -> &'static [&'static str] {
        match self {
            Kind::Panel => &["json"],
            Kind::Editor => &["html", "htm"],
        }
    }
}

/// What a decision was made on: the parts whose growth asks again.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Fingerprint {
    pub kind: Kind,
    #[serde(default)]
    pub patterns: BTreeSet<String>,
    #[serde(default)]
    pub permissions: BTreeSet<String>,
    #[serde(default)]
    pub wildcard: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Decision {
    Approved,
    Declined,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Grant {
    pub decision: Decision,
    #[serde(flatten)]
    pub fingerprint: Fingerprint,
    #[serde(default)]
    pub at: u64,
}

/// A contribution that passed every check.
#[derive(Clone, Debug, PartialEq)]
pub struct Declared {
    pub id: String,
    pub kind: Kind,
    pub title: String,
    pub surface: String,
    pub patterns: Vec<String>,
    pub permissions: Vec<String>,
    pub wildcard: bool,
}

impl Declared {
    fn fingerprint(&self) -> Fingerprint {
        Fingerprint {
            kind: self.kind,
            patterns: self.patterns.iter().cloned().collect(),
            permissions: self.permissions.iter().cloned().collect(),
            wildcard: self.wildcard,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Checked {
    Valid(Declared),
    Invalid {
        id: String,
        kind: Option<Kind>,
        problem: String,
    },
}

/// What grew past the approved fingerprint.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Growth {
    pub patterns: Vec<String>,
    pub permissions: Vec<String>,
    pub wildcard: bool,
    pub kind: bool,
}

impl Growth {
    fn is_empty(&self) -> bool {
        self.patterns.is_empty() && self.permissions.is_empty() && !self.wildcard && !self.kind
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Approved,
    Pending,
    Held(Growth),
    Declined,
}

fn growth(declared: &Fingerprint, granted: &Fingerprint) -> Growth {
    Growth {
        patterns: declared
            .patterns
            .difference(&granted.patterns)
            .cloned()
            .collect(),
        permissions: declared
            .permissions
            .difference(&granted.permissions)
            .cloned()
            .collect(),
        wildcard: declared.wildcard && !granted.wildcard,
        kind: declared.kind != granted.kind,
    }
}

/// The contribution's state against the person's decision on it.
pub fn state(declared: &Fingerprint, grant: Option<&Grant>) -> State {
    let Some(grant) = grant else {
        return State::Pending;
    };
    let grew = growth(declared, &grant.fingerprint);
    match (grant.decision, grew.is_empty()) {
        (Decision::Approved, true) => State::Approved,
        (Decision::Approved, false) => State::Held(grew),
        (Decision::Declined, true) => State::Declined,
        // A declined contribution that asks for more is a new question.
        (Decision::Declined, false) => State::Pending,
    }
}

fn invalid(id: &str, kind: Option<Kind>, problem: impl Into<String>) -> Checked {
    Checked::Invalid {
        id: id.to_string(),
        kind,
        problem: problem.into(),
    }
}

fn valid_id(id: &str) -> bool {
    let mut chars = id.chars();
    id.len() <= 64
        && chars
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && chars
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
}

fn title_of(entry: &Value) -> Result<String, String> {
    let title = entry["title"].as_str().map(str::trim).unwrap_or("");
    if title.is_empty() || title.chars().count() > 80 {
        return Err("`title` must be 1 to 80 characters".into());
    }
    if title.chars().any(char::is_control) {
        return Err("`title` holds a control character".into());
    }
    Ok(title.to_string())
}

/// A pattern matches every file: it holds nothing but wildcards and dots.
fn is_wildcard(pattern: &str) -> bool {
    pattern.chars().all(|c| matches!(c, '*' | '?' | '.'))
}

fn patterns_of(entry: &Value) -> Result<Vec<String>, String> {
    let Some(list) = entry["patterns"].as_array() else {
        return Err("an editor needs `patterns`".into());
    };
    if list.is_empty() || list.len() > MAX_PATTERNS {
        return Err(format!("`patterns` must hold 1 to {MAX_PATTERNS} globs"));
    }
    let mut patterns = Vec::new();
    for pattern in list {
        let Some(pattern) = pattern.as_str() else {
            return Err("a pattern is not a string".into());
        };
        let ok = !pattern.is_empty()
            && pattern.len() <= 64
            && !pattern.contains("..")
            && pattern.chars().all(|c| {
                c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+' | '*' | '?')
            });
        if !ok {
            return Err(format!(
                "pattern {pattern:?} is not a file-name glob (letters, digits, . _ - + * ?)"
            ));
        }
        let pattern = pattern.to_ascii_lowercase();
        if !patterns.contains(&pattern) {
            patterns.push(pattern);
        }
    }
    Ok(patterns)
}

fn permissions_of(entry: &Value, kind: Kind) -> Result<Vec<String>, String> {
    let list = match &entry["permissions"] {
        Value::Null => return Ok(Vec::new()),
        Value::Array(list) => list,
        _ => return Err("`permissions` is not a list".into()),
    };
    let mut permissions = Vec::new();
    for permission in list {
        let Some(permission) = permission.as_str().filter(|p| PERMISSIONS.contains(p)) else {
            return Err(format!("unknown permission {permission}"));
        };
        if !permissions.iter().any(|p| p == permission) {
            permissions.push(permission.to_string());
        }
    }
    if kind == Kind::Panel && !permissions.is_empty() {
        return Err("a panel takes no permissions".into());
    }
    permissions.sort();
    Ok(permissions)
}

/// The surface's file inside the plugin's folder, or why it is refused. Relative, no `..`, no drive or root, and its
/// real path (symlinks followed) stays inside the folder's real path.
pub fn surface_path(root: &str, surface: &str, kind: Kind) -> Result<PathBuf, String> {
    if surface.is_empty() || surface.len() > 512 {
        return Err("`surface` must be a relative path".into());
    }
    if surface.contains(['\0', '\\', ':']) || surface.starts_with('/') {
        return Err("`surface` must be a relative path inside the plugin".into());
    }
    let relative = Path::new(surface);
    if !relative
        .components()
        .all(|part| matches!(part, Component::Normal(_) | Component::CurDir))
    {
        return Err("`surface` leaves the plugin's folder".into());
    }
    let extension = relative
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    if !extension
        .as_deref()
        .is_some_and(|e| kind.surface_extensions().contains(&e))
    {
        return Err(format!(
            "a {} surface must be a {} file",
            if kind == Kind::Panel {
                "panel"
            } else {
                "editor"
            },
            kind.surface_extensions().join(" or ")
        ));
    }
    if root.is_empty() || !Path::new(root).is_absolute() {
        return Err("the plugin's folder is unknown".into());
    }
    let root =
        std::fs::canonicalize(root).map_err(|_| "the plugin's folder is missing".to_string())?;
    let real = std::fs::canonicalize(root.join(relative))
        .map_err(|_| "the surface file is missing".to_string())?;
    if !real.starts_with(&root) {
        return Err("`surface` leaves the plugin's folder".into());
    }
    let meta = std::fs::metadata(&real).map_err(|_| "the surface file is missing".to_string())?;
    if !meta.is_file() {
        return Err("the surface is not a file".into());
    }
    if meta.len() > SURFACE_MAX_BYTES {
        return Err(format!("the surface is over {SURFACE_MAX_BYTES} bytes"));
    }
    Ok(real)
}

fn check_entry(plugin: &Plugin, entry: &Value, kind: Kind) -> Checked {
    let id = entry["id"].as_str().unwrap_or("");
    if !entry.is_object() {
        return invalid("", Some(kind), "a contribution is not an object");
    }
    if !valid_id(id) {
        return invalid(
            id,
            Some(kind),
            "`id` must be 1 to 64 lowercase letters, digits, . _ -",
        );
    }
    if BUILTIN_VIEW_IDS.contains(&id) {
        return invalid(id, Some(kind), "`id` names one of Momo's own views");
    }
    let title = match title_of(entry) {
        Ok(title) => title,
        Err(problem) => return invalid(id, Some(kind), problem),
    };
    let Some(surface) = entry["surface"].as_str() else {
        return invalid(id, Some(kind), "`surface` is missing");
    };
    if let Err(problem) = surface_path(&plugin.root, surface, kind) {
        return invalid(id, Some(kind), problem);
    }
    let patterns = if kind == Kind::Editor {
        match patterns_of(entry) {
            Ok(patterns) => patterns,
            Err(problem) => return invalid(id, Some(kind), problem),
        }
    } else if entry.get("patterns").is_some_and(|p| !p.is_null()) {
        return invalid(id, Some(kind), "a panel takes no `patterns`");
    } else {
        Vec::new()
    };
    let permissions = match permissions_of(entry, kind) {
        Ok(permissions) => permissions,
        Err(problem) => return invalid(id, Some(kind), problem),
    };
    let wildcard = patterns.iter().any(|p| is_wildcard(p));
    Checked::Valid(Declared {
        id: id.to_string(),
        kind,
        title,
        surface: surface.to_string(),
        patterns,
        permissions,
        wildcard,
    })
}

/// Every contribution `plugin` declares, each checked. A `gui` without panels or editors declares none.
pub fn declarations(plugin: &Plugin) -> Vec<Checked> {
    let gui = &plugin.gui;
    if gui.is_null() {
        return Vec::new();
    }
    if !gui.is_object() {
        return vec![invalid("", None, "the manifest's `gui` is not an object")];
    }
    let mut entries: Vec<(&Value, Kind)> = Vec::new();
    for (key, kind) in [("panels", Kind::Panel), ("editors", Kind::Editor)] {
        match &gui[key] {
            Value::Null => {}
            Value::Array(list) => entries.extend(list.iter().map(|entry| (entry, kind))),
            _ => {
                return vec![invalid(
                    "",
                    Some(kind),
                    format!("`gui.{key}` is not a list"),
                )];
            }
        }
    }
    if entries.len() > MAX_CONTRIBUTIONS {
        return vec![invalid(
            "",
            None,
            format!("more than {MAX_CONTRIBUTIONS} contributions"),
        )];
    }
    let mut checked: Vec<Checked> = entries
        .into_iter()
        .map(|(entry, kind)| check_entry(plugin, entry, kind))
        .collect();
    // An id used twice is ambiguous: every contribution of that id is refused, the first one too.
    let mut seen: HashMap<String, usize> = HashMap::new();
    for item in &checked {
        let id = match item {
            Checked::Valid(declared) => &declared.id,
            Checked::Invalid { id, .. } => id,
        };
        if !id.is_empty() {
            *seen.entry(id.clone()).or_default() += 1;
        }
    }
    for item in &mut checked {
        if let Checked::Valid(declared) = item
            && seen.get(&declared.id).copied().unwrap_or(0) > 1
        {
            *item = invalid(&declared.id, Some(declared.kind), "`id` is used twice");
        }
    }
    checked
}

// ----------------------------------------------------------------------------------------------------------------
// The consent record
// ----------------------------------------------------------------------------------------------------------------

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct Record {
    #[serde(default)]
    pub plugins: BTreeMap<String, BTreeMap<String, Grant>>,
}

impl Record {
    fn load(file: &Path) -> Record {
        // What waits for room on a full disk is newer than the file. A damaged record approves nothing.
        waiting_content(file)
            .or_else(|| std::fs::read(file).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn grant(&self, plugin: &str, id: &str) -> Option<&Grant> {
        self.plugins.get(plugin)?.get(id)
    }
}

static RECORDS: LazyLock<Mutex<HashMap<PathBuf, Record>>> = LazyLock::new(Default::default);

fn records() -> MutexGuard<'static, HashMap<PathBuf, Record>> {
    RECORDS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn store_file(user_data: &str) -> Result<PathBuf, Fault> {
    if user_data.is_empty() || !Path::new(user_data).is_absolute() {
        return Err(Fault::new(
            "invalid_params",
            "`userData` must be an absolute folder",
        ));
    }
    Ok(Path::new(user_data).join(STORE_FILE))
}

/// Runs `work` on the record kept in `file`, saving it when `work` says it changed.
fn with_record<T>(file: &Path, work: impl FnOnce(&mut Record) -> (T, bool)) -> Result<T, Fault> {
    let mut all = records();
    let record = all
        .entry(file.to_path_buf())
        .or_insert_with(|| Record::load(file));
    let (out, changed) = work(record);
    if changed {
        let bytes = serde_json::to_vec_pretty(&*record)
            .map_err(|error| Fault::new("internal", error.to_string()))?;
        write_kept(file, &bytes, Some(0o600), 0o700)?;
    }
    Ok(out)
}

// ----------------------------------------------------------------------------------------------------------------
// What the methods answer
// ----------------------------------------------------------------------------------------------------------------

fn row(plugin: &Plugin, checked: &Checked, record: &Record) -> Value {
    match checked {
        Checked::Invalid { id, kind, problem } => json!({
            "plugin": plugin.id,
            "version": plugin.version,
            "id": id,
            "kind": kind,
            "title": id,
            "patterns": [],
            "permissions": [],
            "wildcard": false,
            "state": "invalid",
            "problem": problem,
        }),
        Checked::Valid(declared) => {
            let state = state(
                &declared.fingerprint(),
                record.grant(&plugin.id, &declared.id),
            );
            let mut row = json!({
                "plugin": plugin.id,
                "version": plugin.version,
                "id": declared.id,
                "kind": declared.kind,
                "title": declared.title,
                "patterns": declared.patterns,
                "permissions": declared.permissions,
                "wildcard": declared.wildcard,
                "state": match state {
                    State::Approved => "approved",
                    State::Pending => "pending",
                    State::Held(_) => "held",
                    State::Declined => "declined",
                },
            });
            if let State::Held(growth) = state {
                row["growth"] = json!(growth);
            }
            row
        }
    }
}

fn plugin_valid(plugin: &Plugin) -> bool {
    !plugin.id.is_empty() && plugin.id.len() <= 214 && !plugin.id.chars().any(char::is_control)
}

/// Every contribution of `plugins`, with its state. With `installed`, the consent of every plugin outside it (and
/// outside `plugins`) is forgotten first; the ids forgotten are answered as `pruned`.
pub fn resolve(
    file: &Path,
    plugins: &[Plugin],
    installed: Option<&[String]>,
) -> Result<Value, Fault> {
    let checked: Vec<(&Plugin, Vec<Checked>)> = plugins
        .iter()
        .filter(|plugin| plugin_valid(plugin))
        .map(|plugin| (plugin, declarations(plugin)))
        .collect();
    with_record(file, |record| {
        let mut pruned = Vec::new();
        if let Some(installed) = installed {
            let keep: BTreeSet<&str> = installed
                .iter()
                .map(String::as_str)
                .chain(plugins.iter().map(|plugin| plugin.id.as_str()))
                .collect();
            record.plugins.retain(|plugin, _| {
                let kept = keep.contains(plugin.as_str());
                if !kept {
                    pruned.push(plugin.clone());
                }
                kept
            });
        }
        let contributions: Vec<Value> = checked
            .iter()
            .flat_map(|(plugin, items)| items.iter().map(|item| row(plugin, item, record)))
            .collect();
        let changed = !pruned.is_empty();
        (
            json!({"contributions": contributions, "pruned": pruned}),
            changed,
        )
    })
}

fn find<'a>(
    plugins: &'a [Plugin],
    plugin: &str,
    id: &str,
) -> Result<(&'a Plugin, Declared), Fault> {
    let Some(found) = plugins.iter().find(|candidate| candidate.id == plugin) else {
        return Err(Fault::new(
            "not_found",
            format!("Plugin {plugin:?} is not enabled here"),
        ));
    };
    match declarations(found).into_iter().find(|item| match item {
        Checked::Valid(declared) => declared.id == id,
        Checked::Invalid { id: bad, .. } => bad == id,
    }) {
        Some(Checked::Valid(declared)) => Ok((found, declared)),
        Some(Checked::Invalid { problem, .. }) => Err(Fault::new(
            "invalid_contribution",
            format!("{plugin}/{id} is refused: {problem}"),
        )),
        None => Err(Fault::new(
            "not_found",
            format!("{plugin} declares no UI contribution {id:?}"),
        )),
    }
}

/// Records the person's decision on what `plugin`'s contribution `id` declares now.
pub fn decide(
    file: &Path,
    plugins: &[Plugin],
    plugin: &str,
    id: &str,
    decision: Decision,
    acknowledge_wildcard: bool,
    at: u64,
) -> Result<(), Fault> {
    let (_, declared) = find(plugins, plugin, id)?;
    if decision == Decision::Approved && declared.wildcard && !acknowledge_wildcard {
        return Err(Fault::new(
            "wildcard_unacknowledged",
            format!(
                "{plugin}/{id} would open every file; approve it with the acknowledgement that it takes over Momo's own viewers"
            ),
        ));
    }
    let grant = Grant {
        decision,
        fingerprint: declared.fingerprint(),
        at,
    };
    with_record(file, |record| {
        let grants = record.plugins.entry(plugin.to_string()).or_default();
        let changed = grants.get(id) != Some(&grant);
        grants.insert(id.to_string(), grant);
        ((), changed)
    })
}

/// Forgets every decision on `plugin`'s contributions.
pub fn forget(file: &Path, plugin: &str) -> Result<bool, Fault> {
    with_record(file, |record| {
        let removed = record.plugins.remove(plugin).is_some();
        (removed, removed)
    })
}

/// The approved contribution's surface, read again from inside the plugin's folder.
pub fn surface(file: &Path, plugins: &[Plugin], plugin: &str, id: &str) -> Result<Value, Fault> {
    let (found, declared) = find(plugins, plugin, id)?;
    let approved = with_record(file, |record| {
        let state = state(&declared.fingerprint(), record.grant(plugin, id));
        (state == State::Approved, false)
    })?;
    if !approved {
        return Err(Fault::new(
            "not_approved",
            format!("{plugin}/{id} is not approved"),
        ));
    }
    let path = surface_path(&found.root, &declared.surface, declared.kind)
        .map_err(|problem| Fault::new("invalid_contribution", problem))?;
    // At most one byte past the cap: a file swapped for a larger one after `surface_path` measured it is never read
    // whole.
    let mut bytes = Vec::new();
    std::fs::File::open(&path)
        .and_then(|file| file.take(SURFACE_MAX_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|error| Fault::new("io", error.to_string()))?;
    if bytes.len() as u64 > SURFACE_MAX_BYTES {
        return Err(Fault::new(
            "invalid_contribution",
            "the surface grew past its cap",
        ));
    }
    let content = String::from_utf8(bytes)
        .map_err(|_| Fault::new("invalid_contribution", "the surface is not UTF-8 text"))?;
    Ok(json!({
        "plugin": plugin,
        "id": id,
        "kind": declared.kind,
        "title": declared.title,
        "permissions": declared.permissions,
        "content": content,
    }))
}

// ----------------------------------------------------------------------------------------------------------------
// Registration
// ----------------------------------------------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResolveParams {
    user_data: String,
    plugins: Vec<Plugin>,
    installed: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DecideParams {
    user_data: String,
    plugins: Vec<Plugin>,
    plugin: String,
    contribution: String,
    decision: String,
    #[serde(default)]
    acknowledge_wildcard: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ForgetParams {
    user_data: String,
    plugin: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SurfaceParams {
    user_data: String,
    plugins: Vec<Plugin>,
    plugin: String,
    contribution: String,
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, Fault> + Send + 'static,
) -> Result<T, Fault> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| Fault::new("internal", "The plugin UI read panicked"))?
}

pub fn register(registry: &mut Registry) {
    registry.add("ext.pluginUi.resolve", |call| {
        Box::pin(async move {
            let params: ResolveParams = super::params(&call.params)?;
            let file = store_file(&params.user_data)?;
            Reply::json(
                &blocking(move || resolve(&file, &params.plugins, params.installed.as_deref()))
                    .await?,
            )
        })
    });
    registry.add("ext.pluginUi.decide", |call| {
        Box::pin(async move {
            let params: DecideParams = super::params(&call.params)?;
            let decision = match params.decision.as_str() {
                "approve" => Decision::Approved,
                "decline" => Decision::Declined,
                _ => {
                    return Err(Fault::new(
                        "invalid_params",
                        "`decision` is approve or decline",
                    ));
                }
            };
            let file = store_file(&params.user_data)?;
            let answer = blocking(move || {
                decide(
                    &file,
                    &params.plugins,
                    &params.plugin,
                    &params.contribution,
                    decision,
                    params.acknowledge_wildcard,
                    crate::clock::now_ms(),
                )?;
                resolve(&file, &params.plugins, None)
            })
            .await?;
            Reply::json(&answer)
        })
    });
    registry.add("ext.pluginUi.forget", |call| {
        Box::pin(async move {
            let params: ForgetParams = super::params(&call.params)?;
            let file = store_file(&params.user_data)?;
            let removed = blocking(move || forget(&file, &params.plugin)).await?;
            Reply::json(&json!({ "removed": removed }))
        })
    });
    registry.add("ext.pluginUi.surface", |call| {
        Box::pin(async move {
            let params: SurfaceParams = super::params(&call.params)?;
            let file = store_file(&params.user_data)?;
            Reply::json(
                &blocking(move || {
                    surface(&file, &params.plugins, &params.plugin, &params.contribution)
                })
                .await?,
            )
        })
    });
}

#[cfg(test)]
mod tests;
