//! The existing history.json and v<N> files, and which visuals each tab shows (this launch only: a new launch knows
//! the visuals but no tab shows them until one is opened again).
mod display;
#[cfg(test)]
mod tests;
mod tool;
use crate::handle;
use std::collections::HashMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::disk::{
    saves::{Saves, waiting_content, write_kept},
    tree::{fault, write_atomic_if},
};
use crate::ipc::{Handled, IpcContext};
use crate::server::{Fault, Registry, Reply};

const MAX_VERSIONS: usize = 20;
const MAX_RECORDS: usize = 100;
/// Visuals one tab keeps open at once.
const TAB_VISUALS: usize = 8;

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    File,
    Inline,
    Url,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Version {
    version: u64,
    created_at: u64,
    file: String,
    hash: String,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    id: String,
    label: String,
    kind: Kind,
    target: String,
    cwd: String,
    root: PathBuf,
    entry: String,
    created_at: u64,
    updated_at: u64,
    versions: Vec<Version>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    retired: Vec<Retired>,
}

#[derive(Deserialize, Serialize)]
struct Retired {
    id: String,
    files: Vec<String>,
}

pub(super) fn valid_id(id: &str) -> bool {
    id.len() == 16
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

struct Catalog {
    dir: PathBuf,
    records: Vec<Record>,
    /// The visuals each tab shows, oldest first.
    tabs: HashMap<String, Vec<String>>,
}
static CATALOG: Mutex<Option<Catalog>> = Mutex::new(None);
/// Held by every test that goes through `CATALOG`: one catalog for the process, so a test working on another `dir`
/// would load its own in between.
#[cfg(test)]
static CATALOG_TESTS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
/// The last open in line: each open waits for the one before it to end (main's former `VisualStore.#opening`
/// queue). Taken in the handler's synchronous part, which the server runs in the order the requests came.
static OPEN_TAIL: Mutex<Option<tokio::sync::oneshot::Receiver<()>>> = Mutex::new(None);

/// A place at the end of the line of opens: wait on the returned receiver, hold the sender until the open ends
/// (dropping it, even by a cancelled open, lets the next one go).
fn open_turn() -> (
    Option<tokio::sync::oneshot::Receiver<()>>,
    tokio::sync::oneshot::Sender<()>,
) {
    let (done, next) = tokio::sync::oneshot::channel();
    let before = OPEN_TAIL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .replace(next);
    (before, done)
}

async fn with_catalog<T: Send + 'static>(
    dir: PathBuf,
    op: impl FnOnce(&mut Catalog) -> Result<T, Fault> + Send + 'static,
) -> Result<T, Fault> {
    tokio::task::spawn_blocking(move || {
        let mut slot = CATALOG
            .lock()
            .map_err(|_| Fault::new("internal", "Visual catalog lock poisoned"))?;
        if let Some(catalog) = &mut *slot
            && catalog.dir == dir
        {
            return op(catalog);
        }
        let file = dir.join("history.json");
        let waiting = waiting_content(&file);
        let durable = waiting.is_none();
        let records = match waiting.map_or_else(|| fs::read(&file), Ok) {
            Ok(bytes) => serde_json::from_slice::<Vec<Record>>(&bytes)
                .ok()
                .filter(|records| {
                    records.iter().all(|r| {
                        valid_id(&r.id)
                            && r.versions.iter().all(|v| {
                                v.file.is_empty()
                                    || Path::new(&v.file)
                                        .file_name()
                                        .and_then(|name| name.to_str())
                                        == Some(&v.file)
                            })
                    })
                })
                .unwrap_or_default(),
            Err(e) if e.kind() == ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(fault(&e, "read", &file)),
        };
        let catalog = slot.insert(Catalog {
            dir,
            records,
            tabs: HashMap::new(),
        });
        if durable {
            catalog.prune();
        }
        op(catalog)
    })
    .await
    .map_err(Fault::internal)?
}

/// A `gui_visualize` `open` as the agent gave it (`tool::Action::Open`): what it shows, `target` (a file path, relative
/// to the working directory, or an http(s) address) or inline `html`, exactly one of them; the `label` to give it and
/// the tab's `visual` it is a new version of.
#[derive(Default)]
pub(super) struct Input {
    pub(super) target: Option<String>,
    pub(super) html: Option<String>,
    pub(super) label: Option<String>,
    pub(super) visual: Option<String>,
}

struct Page {
    kind: Kind,
    target: String,
    root: PathBuf,
    entry: String,
    label: String,
    content: Option<Vec<u8>>,
}

impl Input {
    /// Tells the kinds apart and reads the page: inline HTML up to `MAX_HTML`, a web address `previewUrl` accepts
    /// (http(s), no user name or password; its WHATWG spelling), else a file resolved against `cwd` as `path.resolve`.
    /// Takes `target` and `html`; `label` and `visual` stay for the catalog.
    async fn prepare(&mut self, cwd: &str) -> Result<Page, Fault> {
        let mut page = Page {
            kind: Kind::Inline,
            target: String::new(),
            root: PathBuf::new(),
            entry: "index.html".into(),
            label: String::new(),
            content: None,
        };
        // An empty target or html counts as none, as main's `Boolean(input.target)` did.
        let target = self.target.take().filter(|raw| !raw.is_empty());
        let html = self.html.take().filter(|html| !html.is_empty());
        match (target, html.map(String::into_bytes)) {
            (None, Some(bytes)) => {
                if bytes.len() > super::MAX_HTML {
                    return Err(Fault::new("visual", "html is larger than 2 MB"));
                }
                page.content = Some(bytes);
                page.label = "Visual".into();
            }
            (Some(raw), None) if web(&raw) => {
                let url = url::Url::parse(&raw)
                    .ok()
                    .filter(|url| url.username().is_empty() && url.password().is_none())
                    .ok_or_else(|| {
                        Fault::new(
                            "visual",
                            format!("Not a web address the preview opens: {raw}"),
                        )
                    })?;
                page.kind = Kind::Url;
                page.label = match (url.host_str(), url.port()) {
                    (Some(host), Some(port)) => format!("{host}:{port}"),
                    (host, None) => host.unwrap_or_default().to_owned(),
                    (None, Some(_)) => String::new(),
                };
                page.target = url.into();
            }
            (Some(raw), None) => {
                let path = crate::git::read::resolve(cwd, &raw);
                let (target, root, entry, bytes) =
                    super::source(cwd, &raw, Path::new(&path)).await?;
                page.kind = Kind::File;
                page.label = target
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                page.target = target.to_string_lossy().into_owned();
                page.root = root;
                page.entry = entry;
                page.content = Some(bytes);
            }
            _ => return Err(Fault::new("visual", "Give either target or html")),
        }
        Ok(page)
    }
}

/// An http(s) address rather than a file path (`/^https?:\/\//i`).
fn web(raw: &str) -> bool {
    ["http://", "https://"].iter().any(|scheme| {
        raw.get(..scheme.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(scheme))
    })
}

struct Open {
    cwd: String,
    /// The tab it opens in: its own visuals are the ones a new version may go to.
    tab: String,
    input: Input,
}

fn snapshot_folder(dir: &Path, id: &str) -> Result<PathBuf, Fault> {
    fs::create_dir_all(dir).map_err(|e| fault(&e, "mkdir", dir))?;
    let folder = dir.join(id);
    match fs::create_dir(&folder) {
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {
            if !fs::symlink_metadata(&folder)
                .map_err(|e| fault(&e, "lstat", &folder))?
                .is_dir()
            {
                return Err(Fault::new(
                    "visual",
                    "Visual snapshot folder is not a directory",
                ));
            }
        }
        Err(e) => return Err(fault(&e, "mkdir", &folder)),
        Ok(()) => (),
    }
    Ok(folder)
}

impl Catalog {
    /// Adds `page` as a new visual or a new version of the tab's matching one, first in the records: whether the
    /// version it shows is new.
    fn add(
        &mut self,
        p: Open,
        page: Page,
        save: impl FnOnce(&Path, &[u8]) -> Result<bool, Fault>,
    ) -> Result<bool, Fault> {
        let tab_ids = self.tabs.get(&p.tab).cloned().unwrap_or_default();
        let own = || {
            tab_ids
                .iter()
                .filter_map(|id| self.records.iter().position(|r| r.id == *id))
        };
        let existing = p
            .input
            .visual
            .as_ref()
            .and_then(|id| own().find(|&i| self.records[i].id == *id))
            .or_else(|| {
                own().find(|&i| {
                    let r = &self.records[i];
                    r.kind == page.kind
                        && if page.kind == Kind::Inline {
                            p.input.label.as_ref() == Some(&r.label)
                        } else {
                            r.target == page.target
                        }
                })
            });
        let now = crate::clock::now_ms();
        enum Selected {
            Existing(usize),
            New(String),
        }
        let selected = if let Some(i) = existing {
            let r = &self.records[i];
            if r.kind != page.kind {
                return Err(Fault::new(
                    "visual",
                    format!("Visual {} shows a different kind of target", r.id),
                ));
            }
            Selected::Existing(i)
        } else {
            if let Some(id) = p.input.visual {
                return Err(Fault::new("visual", format!("No visual {id} in this tab")));
            }
            if own().count() >= TAB_VISUALS {
                return Err(Fault::new(
                    "visual",
                    format!("This tab already shows {TAB_VISUALS} visuals; close one first"),
                ));
            }
            let mut bytes = [0; 8];
            crate::sys::random(&mut bytes).map_err(|e| Fault::new("visual", e.to_string()))?;
            Selected::New(crate::hex(&bytes))
        };
        let (id, previous) = match &selected {
            Selected::Existing(i) => (&self.records[*i].id, Some(&self.records[*i])),
            Selected::New(id) => (id, None),
        };
        let last = previous.and_then(|r| r.versions.last());
        let digest = page.content.as_ref().map(|b| crate::sha256_hex(b));
        let hash = digest.as_deref().unwrap_or(&page.target);
        let added = last.is_none_or(|v| v.hash != hash)
            || previous.is_some_and(|r| r.target != page.target);
        let version = if added {
            let number = last
                .map_or(0, |v| v.version)
                .checked_add(1)
                .ok_or_else(|| Fault::new("visual", "Invalid visual version"))?;
            let mut file = String::new();
            if let Some(bytes) = page.content {
                let folder = snapshot_folder(&self.dir, id)?;
                let ext = Path::new(&page.entry)
                    .extension()
                    .unwrap_or_default()
                    .to_string_lossy();
                file = format!("v{number}.{}", ext.to_ascii_lowercase());
                write_atomic_if(&folder.join(&file), &bytes, None, 0o777, &|| true)?;
            }
            Some(Version {
                version: number,
                created_at: now,
                file,
                hash: digest.unwrap_or_else(|| page.target.clone()),
            })
        } else {
            None
        };
        let mut retired = self
            .records
            .first_mut()
            .map(|r| std::mem::take(&mut r.retired))
            .unwrap_or_default();
        let mut record = match selected {
            Selected::Existing(i) => self.records.remove(i),
            Selected::New(id) => Record {
                root: if page.kind == Kind::Inline {
                    self.dir.join(&id)
                } else {
                    PathBuf::new()
                },
                id,
                label: page.label,
                kind: page.kind,
                target: String::new(),
                cwd: p.cwd,
                entry: String::new(),
                created_at: now,
                updated_at: now,
                versions: Vec::new(),
                retired: Vec::new(),
            },
        };
        if let Some(label) = p.input.label {
            record.label = label;
        }
        if record.kind == Kind::File {
            record.root = page.root;
        }
        record.entry = page.entry;
        record.target = page.target;
        record.updated_at = now;
        let mut pruned = Vec::new();
        if let Some(v) = version {
            if record.kind == Kind::Url {
                record.versions.clear();
            }
            record.versions.push(v);
            let surplus = record.versions.len().saturating_sub(MAX_VERSIONS);
            pruned.extend(record.versions.drain(..surplus).map(|v| v.file));
        }
        if !pruned.is_empty() {
            retired.push(Retired {
                id: record.id.clone(),
                files: pruned,
            });
        }
        self.records.insert(0, record);
        let evicted = if self.records.len() > MAX_RECORDS {
            self.records.split_off(MAX_RECORDS)
        } else {
            Vec::new()
        };
        for r in &evicted {
            if !r.versions.iter().all(|v| v.file.is_empty()) {
                retired.push(Retired {
                    id: r.id.clone(),
                    files: r
                        .versions
                        .iter()
                        .filter(|v| !v.file.is_empty())
                        .map(|v| v.file.clone())
                        .collect(),
                });
            }
        }
        self.records[0].retired = retired;
        let bytes = serde_json::to_vec(&self.records).map_err(Fault::internal)?;
        if save(&self.dir.join("history.json"), &bytes)? {
            self.prune();
        }
        for ids in self.tabs.values_mut() {
            ids.retain(|id| !evicted.iter().any(|r| r.id == *id));
        }
        let shown = self.tabs.entry(p.tab).or_default();
        if !shown.contains(&self.records[0].id) {
            shown.push(self.records[0].id.clone());
        }
        Ok(added)
    }

    /// The visuals `tab` shows, oldest first.
    fn shown(&self, tab: &str) -> &[String] {
        self.tabs.get(tab).map(Vec::as_slice).unwrap_or_default()
    }

    /// Show visual `id` from "All visuals" in `tab` too (its oldest goes past `TAB_VISUALS`); false when no visual is
    /// `id`.
    fn show(&mut self, tab: String, id: String) -> bool {
        if !self.records.iter().any(|r| r.id == id) {
            return false;
        }
        let ids = self.tabs.entry(tab).or_default();
        if !ids.contains(&id) {
            ids.push(id);
            let surplus = ids.len().saturating_sub(TAB_VISUALS);
            ids.drain(..surplus);
        }
        true
    }

    fn hide(&mut self, tab: &str, id: &str) {
        if let Some(ids) = self.tabs.get_mut(tab) {
            ids.retain(|shown| shown != id);
            if ids.is_empty() {
                self.tabs.remove(tab);
            }
        }
    }
}

impl Catalog {
    fn prune(&mut self) {
        let Some(head) = self.records.first_mut() else {
            return;
        };
        let mut retired = std::mem::take(&mut head.retired);
        retired.retain(|batch| match self.remove_retired(batch) {
            Ok(removed) => !removed,
            Err(error) => {
                eprintln!("momo-core: visual cleanup: {}", error.message);
                true
            }
        });
        self.records[0].retired = retired;
    }

    fn remove_retired(&self, batch: &Retired) -> Result<bool, Fault> {
        if !valid_id(&batch.id) {
            return Ok(true);
        }
        let folder = self.dir.join(&batch.id);
        match fs::symlink_metadata(&folder) {
            Ok(meta) if !meta.is_dir() => return Ok(true),
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(true),
            Err(e) => return Err(fault(&e, "lstat", &folder)),
            Ok(_) => (),
        }
        let real_folder = fs::canonicalize(&folder).map_err(|e| fault(&e, "realpath", &folder))?;
        let folder = PathBuf::from(crate::fs::disk::spelled(&real_folder));
        let mut removed = true;
        for name in &batch.files {
            let Some((number, ext)) = name.strip_prefix('v').and_then(|name| name.split_once('.'))
            else {
                continue;
            };
            if number.is_empty()
                || !number.bytes().all(|n| n.is_ascii_digit())
                || !ext.bytes().all(|b| b.is_ascii_alphanumeric())
                || super::mime(Path::new(name), false).is_none()
            {
                continue;
            }
            let path = folder.join(name);
            if self.records.iter().any(|r| {
                (r.id == batch.id && r.versions.iter().any(|v| v.file.eq_ignore_ascii_case(name)))
                    || (r.kind == Kind::File
                        && Path::new(&r.target)
                            .as_os_str()
                            .eq_ignore_ascii_case(path.as_os_str()))
            }) {
                removed = false;
                continue;
            }
            remove_if_exists(fs::remove_file(&path), &path)?;
        }
        if !self.records.iter().any(|r| r.id == batch.id)
            && let Err(e) = fs::remove_dir(&folder)
            && !matches!(e.kind(), ErrorKind::NotFound | ErrorKind::DirectoryNotEmpty)
        {
            return Err(fault(&e, "rmdir", &folder));
        }
        Ok(removed)
    }

    fn retry_landed(&mut self, file: &Path, bytes: &[u8], waiting: bool) {
        if !waiting
            && self.records.first().is_some_and(|r| !r.retired.is_empty())
            && serde_json::to_vec(&self.records).ok().as_deref() == Some(bytes)
            && fs::read(file).ok().as_deref() == Some(bytes)
        {
            self.prune();
        }
    }
}

// A retry releases the saves lock first: opens hold the catalog lock before they write.
pub fn saved_after_retry(file: &Path, bytes: &[u8], saves: &Saves) {
    if file.file_name().is_none_or(|name| name != "history.json") {
        return;
    }
    if let Ok(mut slot) = CATALOG.lock()
        && let Some(catalog) = slot.as_mut()
        && file.parent() == Some(&catalog.dir)
    {
        catalog.retry_landed(file, bytes, saves.waiting_for_space(file));
    }
}

fn remove_if_exists(result: std::io::Result<()>, path: &Path) -> Result<(), Fault> {
    match result {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(fault(&e, "rm", path)),
        _ => Ok(()),
    }
}

/// An `omp-visual:` request as the visual session got it: `url` its address.
#[derive(Deserialize)]
struct FileQuery {
    dir: PathBuf,
    url: String,
}

async fn file(p: FileQuery) -> Result<Reply, Fault> {
    let selected = match super::named(&p.url) {
        Some((id, version, relative)) => {
            with_catalog(p.dir, move |catalog| {
                let Some(r) = catalog
                    .records
                    .iter()
                    .find(|r| r.id == id && r.kind != Kind::Url)
                else {
                    return Ok(None);
                };
                let location = if relative == r.entry {
                    let Some(v) = r
                        .versions
                        .iter()
                        .find(|v| Some(v.version) == version && !v.file.is_empty())
                    else {
                        return Ok(None);
                    };
                    super::Location::Snapshot {
                        dir: catalog.dir.clone(),
                        id,
                        file: v.file.clone(),
                    }
                } else if r.kind == Kind::File {
                    super::Location::Asset {
                        root: r.root.clone(),
                        relative,
                    }
                } else {
                    return Ok(None);
                };
                Ok(Some(super::Request {
                    entry: PathBuf::from(&r.entry),
                    location,
                }))
            })
            .await?
        }
        None => None,
    };
    super::file(selected).await
}

/// Resolve a window's visual command against one catalog snapshot, including the tab membership check.
#[derive(Deserialize)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum TabAction {
    OpenVisual {
        visual_id: String,
    },
    ShowVisual {
        visual_id: String,
        version: Option<u64>,
    },
    RestoreVisuals,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TabRequest {
    pub tab_id: String,
    #[serde(flatten)]
    action: TabAction,
}

/// The ordered pages to display, resolved under the same catalog lock as any membership change.
pub async fn tab_views(dir: PathBuf, request: TabRequest) -> Result<serde_json::Value, Fault> {
    let TabRequest { tab_id, action } = request;
    with_catalog(dir, move |c| {
        let (ids, version) = match &action {
            TabAction::OpenVisual { visual_id } if c.show(tab_id.clone(), visual_id.clone()) => {
                (std::slice::from_ref(visual_id), None)
            }
            TabAction::ShowVisual { visual_id, version }
                if c.shown(&tab_id).contains(visual_id) =>
            {
                (std::slice::from_ref(visual_id), *version)
            }
            TabAction::RestoreVisuals => (c.shown(&tab_id), None),
            _ => return Err(Fault::new("visual", "Unknown visual")),
        };
        let views: Vec<_> = ids
            .iter()
            .filter_map(|id| {
                c.records
                    .iter()
                    .find(|r| &r.id == id)
                    .map(|r| display::shown(r, version))
            })
            .collect();
        Ok(serde_json::Value::Array(views))
    })
    .await
}

pub fn register(registry: &mut Registry) {
    registry.add("visual.file", |call| {
        Box::pin(async move { file(call.params()?).await })
    });
    #[derive(Deserialize)]
    struct TabCall {
        dir: PathBuf,
        #[serde(flatten)]
        request: TabRequest,
    }
    handle!(registry, "visual.tab", |call| async move {
        let TabCall { dir, request } = call.params()?;
        Reply::json(&tab_views(dir, request).await?)
    });
    /// One step of a `gui_visualize` call (`runVisualizeTool`, and a person's "Open in Preview", `preview:open-file`,
    /// as an `open` of the file): `args` as the agent gave them and, once main looked where a step asked, what it
    /// `seen`.
    #[derive(Deserialize)]
    struct ToolCall {
        dir: PathBuf,
        tab: String,
        cwd: String,
        args: serde_json::Value,
        seen: Option<tool::Seen>,
    }
    registry.add("visual.tool", |call| {
        let parsed = call.params::<ToolCall>().map(|p| {
            let action = tool::Action::parse(&p.args);
            (p, action)
        });
        // Opens run one at a time in the order they came, reading the file included: a second open of the same target
        // finds the first's visual in the tab and adds a version to it instead of a visual of its own. An open takes
        // its place in that line here, in the order the calls came.
        // A call with what main `seen` only words it, so it takes no turn.
        let turn = matches!(&parsed, Ok((p, Ok(tool::Action::Open(_)))) if p.seen.is_none())
            .then(open_turn);
        Box::pin(async move {
            let (p, action) = parsed?;
            let action = match action {
                Ok(action) => action,
                Err(reason) => return Reply::json(&tool::invalid(&reason)),
            };
            if let Some(seen) = p.seen {
                return Reply::json(&tool::seen(seen));
            }
            let tool::Action::Open(input) = action else {
                let id = action.visual().unwrap_or_default().to_owned();
                let tab = p.tab;
                return with_catalog(p.dir, move |c| {
                    Reply::json(&if !c.shown(&tab).contains(&id) {
                        tool::not_in_tab(&id)
                    } else if let tool::Action::Close(_) = action {
                        c.hide(&tab, &id);
                        tool::closed(&id)
                    } else {
                        tool::look(&action).unwrap_or_default()
                    })
                })
                .await;
            };
            let open = Open {
                cwd: p.cwd,
                tab: p.tab,
                input,
            };
            open_in_turn(turn.unwrap_or_else(open_turn), p.dir, open).await
        })
    });
}

/// Runs one open in its `turn` (`open_turn`, taken when the request came): waits for the open before it, reads the page
/// and adds it to the catalog; the agent's text names the record it shows and whether its version is new.
async fn open_in_turn(
    turn: (
        Option<tokio::sync::oneshot::Receiver<()>>,
        tokio::sync::oneshot::Sender<()>,
    ),
    dir: PathBuf,
    open: Open,
) -> Result<Reply, Fault> {
    Reply::json(&opened_in_turn(turn, dir, open).await?)
}

/// `open_in_turn`'s step itself (`tool::opened`), for a caller that reads it instead of passing it on.
async fn opened_in_turn(
    (before, _turn): (
        Option<tokio::sync::oneshot::Receiver<()>>,
        tokio::sync::oneshot::Sender<()>,
    ),
    dir: PathBuf,
    mut open: Open,
) -> Result<serde_json::Value, Fault> {
    if let Some(before) = before {
        let _ = before.await;
    }
    let page = open.input.prepare(&open.cwd).await?;
    with_catalog(dir, move |c| {
        let added = c.add(open, page, |file, bytes| {
            write_kept(file, bytes, None, 0o777)
        })?;
        Ok(tool::opened(&c.records[0], added))
    })
    .await
}

/// A person's "Open in Preview" on a page or picture of the Files viewer (`preview:open-file`, the core's
/// `ipc/preview.rs`): `file` of tab `tab`'s folder `cwd` opened exactly as the agent's `visual.tool` `open` of it, with
/// the same checks, limits and line of opens (its turn is taken here, when the request came). `Ok(visual)` is the
/// visual the tab's window reveals; `Err(text)` the text that refused the arguments; a fault is the open's own.
pub fn open_file(
    dir: PathBuf,
    tab: String,
    cwd: String,
    file: &str,
) -> impl Future<Output = Result<Result<String, String>, Fault>> + Send + use<> {
    let action = tool::Action::parse(&serde_json::json!({ "action": "open", "target": file }));
    let turn = matches!(action, Ok(tool::Action::Open(_))).then(open_turn);
    async move {
        let input = match action {
            Ok(tool::Action::Open(input)) => input,
            Ok(_) => return Ok(Err("Invalid file".to_owned())),
            Err(reason) => return Ok(Err(text_of(&tool::invalid(&reason)))),
        };
        let open = Open { cwd, tab, input };
        let step = opened_in_turn(turn.unwrap_or_else(open_turn), dir, open).await?;
        match step["reveal"].as_str() {
            Some(visual) if step["isError"] != true => Ok(Ok(visual.to_owned())),
            _ => Ok(Err(text_of(&step))),
        }
    }
}

fn text_of(step: &serde_json::Value) -> String {
    step["text"].as_str().unwrap_or("Invalid file").to_owned()
}

/// Direct core IPC `preview:visuals`, the one way to list the visuals ("All visuals"): `PreviewVisualRecord[]` of
/// `<userData>/visuals`, the folder main's `VisualStore` is made with.
pub fn ipc_visuals(ctx: IpcContext, _args: Vec<serde_json::Value>) -> Handled {
    Box::pin(async move {
        let user_data = ctx
            .user_data
            .ok_or_else(|| Fault::new("internal", "userData is not known"))?;
        let dir = user_data.join("visuals");
        let list = with_catalog(dir, |c| {
            serde_json::to_value(display::Summaries(&c.records)).map_err(Fault::internal)
        })
        .await?;
        Ok(Some(list))
    })
}

#[cfg(test)]
mod ipc_tests {
    use super::*;
    use crate::ipc::Caller;
    use serde_json::json;

    #[tokio::test]
    async fn ipc_visuals_returns_empty_and_persisted_summaries() {
        let _catalog = CATALOG_TESTS.lock().await;
        let user_data = tempfile::tempdir().unwrap();
        let ctx = || IpcContext {
            caller: Caller {
                key: "w1".into(),
                window: Some(1),
                conn_id: None,
                device_id: None,
                schedule_reservation_id: None,
                native_window: None,
            },
            user_data: Some(user_data.path().to_path_buf()),
        };

        let empty = ipc_visuals(ctx(), vec![]).await.unwrap().unwrap();
        assert_eq!(empty, json!([]));

        let visuals_dir = user_data.path().join("visuals");
        std::fs::create_dir_all(&visuals_dir).unwrap();
        std::fs::write(
            visuals_dir.join("history.json"),
            serde_json::to_vec(&json!([{
                "id": "0123456789abcdef",
                "label": "Chart",
                "kind": "inline",
                "target": "",
                "cwd": "/tmp",
                "root": "/tmp",
                "entry": "index.html",
                "createdAt": 100,
                "updatedAt": 200,
                "versions": [{"version": 1, "createdAt": 100, "file": "v1.html", "hash": "abc"}]
            }]))
            .unwrap(),
        )
        .unwrap();
        // Reset cached catalog dir to force reload of the freshly written file.
        *CATALOG.lock().unwrap() = None;

        let list = ipc_visuals(ctx(), vec![]).await.unwrap().unwrap();
        assert_eq!(
            list,
            json!([{
                "id": "0123456789abcdef",
                "label": "Chart",
                "kind": "inline",
                "target": "",
                "cwd": "/tmp",
                "createdAt": 100,
                "updatedAt": 200,
                "versions": 1
            }])
        );
    }
}
