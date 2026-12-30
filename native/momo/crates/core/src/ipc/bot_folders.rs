//! A folder pick belongs to one desktop window. Only its current preview can be
//! started, once. No page sends a path to open, a receiver path or a profile.
use super::{Caller, Handled, IpcContext, shell_request};
use crate::pool::attachments::{OwnerTarget, owner_target};
use crate::remote::attachments::{
    Omissions, Packed, Progress, Refusal, Selection, Skip, Store, StoredStatus, Totals,
};
use crate::server::Fault;
use crate::web::uploads::uuid;
use momo_base::relock::Relock;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex},
    time::Duration,
};
use tokio::{task::AbortHandle, time::Instant};

mod rooms;
use rooms::{Plan, Room};

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(untagged)]
enum Route {
    Tab(Target),
    Room(Room),
}

type Result<T> = std::result::Result<T, Refusal>;

#[derive(Clone, Hash, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Target {
    tab_id: String,
    #[serde(deserialize_with = "Option::deserialize")]
    bot_id: Option<String>,
    device: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Scan {
    selection_id: String,
    target: Route,
    include_dirs: Vec<String>,
    #[serde(default)]
    previous_paths: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Start {
    id: String,
    target: Route,
    secrets: Vec<String>,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "camelCase", deny_unknown_fields)]
enum Action {
    #[serde(rename = "folderPick")]
    Pick { dropped: Option<String> },
    #[serde(rename = "folderScan")]
    Scan { request: Scan },
    #[serde(rename = "folderStart")]
    Start { request: Start },
    #[serde(rename = "folderStatus")]
    Status { id: String },
    #[serde(rename = "folderCancel")]
    Cancel { id: String },
    #[serde(rename = "folderList")]
    List {},
    #[serde(rename = "folderRemove")]
    Remove { key: String },
}

pub(super) fn handles(request: &Value) -> bool {
    request["action"].as_str().is_some_and(|name| {
        name.starts_with("folder")
            || matches!(
                name,
                "roomFolderPlan"
                    | "roomAttachmentStep"
                    | "roomAttachmentCheck"
                    | "roomAttachmentPost"
            )
            || (name == "roomPost"
                && (request.get("folderPlan").is_some() || request.get("folders").is_some()))
    })
}

pub(super) fn command(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let win = ctx
            .caller
            .desktop_window()
            .ok_or_else(|| Fault::new("access_denied", "Desktop owner required"))?;
        let invalid = || Fault::invalid_params("Invalid desktop folder request");
        let [request] = <[Value; 1]>::try_from(args).map_err(|_| invalid())?;
        let profile = ctx.user_data.as_deref().ok_or_else(invalid)?;
        let owner = Owner {
            win,
            profile: profile.to_owned(),
        };
        if request["action"] == "roomPost" {
            let post = rooms::resolve(&owner, request).map_err(|_| invalid())?;
            return super::bot_connectors::forward(ctx, vec![post]).await;
        }
        let action: Action = serde_json::from_value(request).map_err(|_| invalid())?;
        let result = match action {
            Action::Pick { dropped } => {
                let path: Option<String> =
                    shell_request("sidecar.pickFolder", &json!({"wc":win, "cwd":""})).await?;
                let Some(path) = path.filter(|s| !s.is_empty()) else {
                    return Ok(Some(Value::Null));
                };
                if let Some(expected) = dropped
                    && Path::new(&path).file_name().and_then(|n| n.to_str())
                        != Some(expected.as_str())
                {
                    return Err(Fault::new("invalid_path", "Choose the folder you dropped"));
                }
                return remember(owner, path).await.map(Some).map_err(|_| {
                    Fault::new("invalid_path", "Choose a readable folder without links")
                });
            }
            Action::Scan { request } => scan(&ctx, owner, request).await,
            Action::Start { request } => start(owner, ctx.caller, request),
            Action::Status { id } => return Ok(Some(status(&owner, &id))),
            Action::Cancel { id } => cancel(&owner, &id),
            Action::List {} => inventory(&ctx, profile).await,
            Action::Remove { key } => Store::new(profile)
                .delete(&ctx.caller, &key)
                .await
                .map(|()| json!({"ok":true})),
        };
        Ok(Some(result.unwrap_or_else(
            |error| json!({"ok":false, "error":error}),
        )))
    })
}

async fn inventory(ctx: &IpcContext, profile: &Path) -> Result<Value> {
    let records = Store::new(profile).list(&ctx.caller).await?;
    tokio::task::spawn_blocking(move || {
        let mut items = Vec::with_capacity(records.len());
        for item in records {
            let status = match item.status {
                StoredStatus::Incoming => "incoming",
                StoredStatus::Extracting => "extracting",
                StoredStatus::Complete => "complete",
                StoredStatus::Missing => "missing",
                StoredStatus::CleanupPending => "cleanupPending",
                StoredStatus::Corrupt => "corrupt",
            };
            let mut row = json!({
                "key":item.key, "directory":item.directory, "status":status,
                "storedBytes":item.stored_bytes, "diskBytes":item.disk_bytes,
                "reservedBytes":item.reserved_bytes
            });
            if let Some(label) = item.directory.as_deref().and_then(received_label) {
                row["label"] = label.into();
            }
            items.push(row);
        }
        let mut answer = json!({"ok":true});
        answer["items"] = Value::Array(items);
        answer
    })
    .await
    .map_err(|_| Refusal::Io)
}

// Only Store can provide a completed payload directory. A display name is
// never used to locate a copy or authorize cleanup.
fn received_label(path: &Path) -> Option<String> {
    use crate::fs::disk::{Kind, directory_identity, entries};
    let before = directory_identity(path).ok()?;
    let name = entries(path)
        .ok()?
        .into_iter()
        .filter(|entry| {
            matches!(entry.kind, Kind::Dir)
                && Selection::valid_root_name(&entry.name)
                && !entry.name.chars().any(char::is_control)
        })
        .map(|entry| entry.name)
        .min()?;
    (directory_identity(path).ok()? == before).then_some(name)
}

#[derive(Clone, PartialEq, Eq)]
struct Owner {
    win: i64,
    profile: PathBuf,
}

#[derive(Clone)]
struct Source {
    path: PathBuf,
    name: String,
    identity: String,
}

async fn identify(path: PathBuf) -> Result<String> {
    tokio::task::spawn_blocking(move || {
        if !path.is_absolute() || path.parent().is_none() {
            return Err(Refusal::UnsafePath);
        }
        for component in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
            if crate::fs::disk::linked(&component.symlink_metadata()?) {
                return Err(Refusal::Link);
            }
        }
        Ok(crate::fs::disk::directory_identity(&path)?)
    })
    .await
    .map_err(|_| Refusal::Io)?
}

impl Source {
    async fn check(&self) -> Result<()> {
        if identify(self.path.clone()).await.as_ref() == Ok(&self.identity) {
            Ok(())
        } else {
            Err(Refusal::SourceChanged)
        }
    }
}

struct Pick {
    owner: Owner,
    source: Source,
    current: Option<Transfer>,
}

struct Transfer {
    id: String,
    target: Route,
    state: State,
}

enum State {
    Scanning,
    Preview(Box<Preview>),
    Running {
        abort: AbortHandle,
        progress: Progress,
    },
    Ended(Value),
}

impl Drop for Transfer {
    fn drop(&mut self) {
        if let State::Running { abort, .. } = &self.state {
            abort.abort();
        }
    }
}

static PICKS: LazyLock<Mutex<HashMap<String, Pick>>> = LazyLock::new(Default::default);

pub(super) fn window_closed(win: i64) {
    COPIES.relock().retain(|(window, _, _), _| *window != win);
    PICKS.relock().retain(|_, pick| pick.owner.win != win);
    rooms::close(win);
}

pub(super) fn tab_released(tab: &str) {
    COPIES
        .relock()
        .retain(|(_, target, _), _| target.tab_id != tab);
    PICKS.relock().retain(|_, pick| {
        !pick
            .current
            .as_ref()
            .is_some_and(|t| matches!(&t.target, Route::Tab(target) if target.tab_id == tab))
    });
}

async fn remember(owner: Owner, path: String) -> Result<Value> {
    let path = PathBuf::from(path);
    let identity = identify(path.clone()).await?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or(Refusal::UnsupportedName)?
        .to_owned();
    let id = uuid();
    let response = json!({"selectionId":id,"path":path,"name":name});
    PICKS.relock().insert(
        id,
        Pick {
            owner,
            source: Source {
                path,
                name,
                identity,
            },
            current: None,
        },
    );
    Ok(response)
}

fn matching<'a>(
    picks: &'a mut HashMap<String, Pick>,
    owner: &Owner,
    id: &str,
) -> Result<&'a mut Pick> {
    picks
        .values_mut()
        .find(|p| p.owner == *owner && p.current.as_ref().is_some_and(|t| t.id == id))
        .ok_or(Refusal::Cancelled)
}

fn cancel(owner: &Owner, id: &str) -> Result<Value> {
    let mut picks = PICKS.relock();
    let released = rooms::release(owner, id);
    if picks.get(id).is_some_and(|p| p.owner == *owner) {
        picks.remove(id);
    } else if let Ok(pick) = matching(&mut picks, owner, id) {
        pick.current = None;
    } else if !released {
        return Err(Refusal::Cancelled);
    }
    Ok(json!({"ok":true}))
}

fn status(owner: &Owner, id: &str) -> Value {
    let mut picks = PICKS.relock();
    match matching(&mut picks, owner, id)
        .ok()
        .and_then(|p| p.current.as_ref())
        .map(|t| &t.state)
    {
        Some(State::Running { progress, .. }) => json!(progress),
        Some(State::Ended(answer)) => answer.clone(),
        _ => failed(Refusal::Cancelled),
    }
}

fn failed(error: Refusal) -> Value {
    json!({"phase":"failed","error":error})
}

// A scan takes the old preview out of circulation *before* it waits on
// filesystem or pool work. A late result can never replace a newer preview.
fn begin(owner: &Owner, request: &Scan, id: &str) -> Result<Source> {
    let mut picks = PICKS.relock();
    let pick = picks
        .get_mut(&request.selection_id)
        .filter(|pick| pick.owner == *owner)
        .ok_or(Refusal::AccessDenied)?;
    pick.current = Some(Transfer {
        id: id.to_owned(),
        target: request.target.clone(),
        state: State::Scanning,
    });
    Ok(pick.source.clone())
}

const REVIEW_TIME: Duration = Duration::from_secs(15 * 60);

impl Route {
    fn destination(&self) -> String {
        json!(self).to_string()
    }
}

async fn inspect(
    source: &Source,
    request: &Scan,
    id: &str,
    copy: bool,
) -> Result<Option<Selection>> {
    source.check().await?;
    if !copy {
        return if request.include_dirs.is_empty() {
            Ok(None)
        } else {
            Err(Refusal::InvalidManifest)
        };
    }
    let parent = source.path.parent().ok_or(Refusal::UnsafePath)?;
    let selection = Selection::scan(
        parent.to_owned(),
        vec![source.name.clone()],
        request.include_dirs.iter().cloned().collect::<HashSet<_>>(),
        id.to_owned(),
        request.target.destination(),
    )
    .await?;
    source.check().await?;
    Ok(Some(selection))
}

fn preview(id: &str, selection: Option<&Selection>, totals: Totals) -> Value {
    let mut excluded = Vec::new();
    let mut problems = Vec::new();
    if let Some(plan) = selection {
        for entry in plan.excluded() {
            let reason = match entry.reason {
                Skip::Secret => "secret",
                Skip::Regenerable => "regenerable",
                Skip::Link => "link",
            };
            excluded.push(json!({"source":entry.source,"reason":reason}));
        }
        for issue in plan.problems() {
            problems.push(json!({"source":issue.source,"reason":if issue.reason == Refusal::NameCollision {"nameCollision"} else {"unsupportedName"}}) );
        }
    }
    let mut answer = json!({"ok":true, "id":id, "totals":totals, "kind":if selection.is_some() {"remote"} else {"local"}});
    answer["excluded"] = Value::Array(excluded);
    answer["problems"] = Value::Array(problems);
    answer
}

fn start(owner: Owner, caller: Caller, request: Start) -> Result<Value> {
    let mut picks = PICKS.relock();
    let pick = matching(&mut picks, &owner, &request.id)?;
    let current = pick.current.as_mut().ok_or(Refusal::Cancelled)?;
    if !matches!(current.state, State::Preview(_)) {
        return Err(Refusal::AccessDenied);
    }
    let State::Preview(review) = std::mem::replace(
        &mut current.state,
        State::Ended(failed(Refusal::AccessDenied)),
    ) else {
        unreachable!()
    };
    if current.target != request.target || review.at.elapsed() >= REVIEW_TIME {
        return Err(Refusal::AccessDenied);
    }
    let source = pick.source.clone();
    let task = tokio::spawn(async move {
        let id = request.id.clone();
        let report = |progress| {
            let mut picks = PICKS.relock();
            if let Ok(pick) = matching(&mut picks, &owner, &id)
                && let Some(Transfer {
                    state: State::Running { progress: last, .. },
                    ..
                }) = &mut pick.current
            {
                *last = progress;
            }
        };
        let ctx = IpcContext {
            caller,
            user_data: Some(owner.profile.clone()),
        };
        let outcome = review.send(source, ctx, request, report).await;
        let mut picks = PICKS.relock();
        if let Ok(pick) = matching(&mut picks, &owner, &id)
            && let Some(current) = &mut pick.current
        {
            current.state = State::Ended(match outcome {
                Ok(Completion::Tab(answer)) => answer,
                Ok(Completion::Room(grant)) => rooms::finish(owner, id, grant),
                Err(error) => failed(error),
            });
        }
    });
    current.state = State::Running {
        abort: task.abort_handle(),
        progress: Progress::Packing,
    };
    Ok(json!({"ok":true}))
}

struct Preview {
    at: Instant,
    selection: Option<Selection>,
    bound: Bound,
    previous: Totals,
}

enum Bound {
    Tab(Destination, Option<Box<OwnerTarget>>),
    Room(Plan),
}

impl Bound {
    async fn check(&self, ctx: &IpcContext) -> Result<()> {
        match self {
            Self::Tab(target, chat) => {
                if let Some(chat) = chat {
                    chat.held().await?;
                }
                target.held().await
            }
            Self::Room(plan) => plan.check(ctx).await,
        }
    }
}

struct Destination {
    chat_id: Option<String>,
    win: i64,
    target: Target,
    session: String,
    cwd: String,
}

// Draft chips outlive the picker. The page supplies only chip paths, never
// sizes. Count received folders on this tab, including approved secrets.
type Copies = HashMap<(i64, Target, String), HashMap<String, Totals>>;
static COPIES: LazyLock<Mutex<Copies>> = LazyLock::new(Default::default);

impl Destination {
    fn scope(&self) -> (i64, Target, String) {
        (self.win, self.target.clone(), self.session.clone())
    }

    fn record(&self, path: &str, totals: Totals) {
        COPIES
            .relock()
            .entry(self.scope())
            .or_default()
            .insert(path.to_owned(), totals);
    }

    fn previous(&self, paths: &[String]) -> Totals {
        let copies = COPIES.relock();
        let Some(known) = copies.get(&self.scope()) else {
            return Totals::default();
        };
        paths
            .iter()
            .filter_map(|path| known.get(path).copied())
            .fold(Totals::default(), Totals::with_folder)
    }

    fn from_rows(win: i64, target: &Target, rows: &Value) -> Option<Self> {
        let row = rows.as_array()?.iter().find(|r| {
            r["tabId"] == target.tab_id
                && !target.tab_id.is_empty()
                && r["device"] == json!(target.device)
                && (r["botChatId"].is_null() || r["botChatId"] == json!(target.bot_id))
                && target.bot_id.as_ref().is_none_or(|id| !id.is_empty())
                && target
                    .device
                    .as_ref()
                    .is_none_or(|device| !device.is_empty())
        })?;
        Some(Self {
            win,
            chat_id: row["botChatId"].as_str().map(str::to_owned),
            target: target.clone(),
            session: match row["sessionPath"].as_str().filter(|s| !s.is_empty()) {
                Some(path) => path.to_owned(),
                None if target.bot_id.is_none() => String::new(),
                None => return None,
            },
            cwd: row["cwd"].as_str().filter(|s| !s.is_empty())?.to_owned(),
        })
    }

    async fn pin(win: i64, target: &Target) -> Result<Self> {
        let rows = crate::pool::ipc_tabs_for_window(None, win)
            .await
            .map_err(|_| Refusal::AccessDenied)?;
        Self::from_rows(win, target, &rows).ok_or(Refusal::AccessDenied)
    }

    // A paired tab opened directly from Home may have no botChatId. Match
    // its live session against the host's registered bot before scanning.
    fn registered(&self, state: &Value) -> bool {
        let host = match &self.target.device {
            None => state,
            Some(device) => {
                let Some(host) = state["remote"]
                    .as_array()
                    .and_then(|hosts| hosts.iter().find(|h| h["device"] == *device))
                else {
                    return self.target.bot_id.is_none();
                };
                host
            }
        };
        let Some(bots) = host["bots"].as_array() else {
            return false;
        };
        let registered = bots.iter().find(|bot| {
            !self.session.is_empty()
                && (bot["home"] == self.session
                    || bot["sessions"]
                        .as_array()
                        .is_some_and(|sessions| sessions.iter().any(|s| *s == self.session)))
        });
        match (&self.target.bot_id, registered) {
            (None, None) => true,
            (Some(id), Some(bot)) => {
                bot["id"] == *id && bot["paused"] != true && bot["folder"] == self.cwd
            }
            _ => false,
        }
    }

    async fn authorize(&self, ctx: &IpcContext) -> Result<()> {
        let state =
            super::bot_connectors::ipc_bots_command(ctx.clone(), vec![json!({"action":"get"})])
                .await
                .ok()
                .flatten()
                .ok_or(Refusal::AccessDenied)?;
        if !self.registered(&state) {
            return Err(Refusal::AccessDenied);
        }
        self.held().await
    }

    async fn owner_route(&self) -> Result<Option<OwnerTarget>> {
        // The local tab ID is not a host address. Only the pool can resolve
        // the remote handle and bind it to the original session generation.
        let Some(bot) = &self.chat_id else {
            return if self.target.device.is_none() {
                Ok(None)
            } else {
                Err(Refusal::UpdateRequired)
            };
        };
        owner_target(
            self.win,
            self.target.tab_id.clone(),
            bot.clone(),
            self.target.device.clone(),
        )
        .await
        .map(Some)
    }

    async fn held(&self) -> Result<()> {
        let current = Self::pin(self.win, &self.target).await?;
        if current.session != self.session
            || current.cwd != self.cwd
            || current.chat_id != self.chat_id
        {
            return Err(Refusal::AccessDenied);
        }
        Ok(())
    }
}

async fn scan(ctx: &IpcContext, owner: Owner, request: Scan) -> Result<Value> {
    let id = uuid();
    let source = begin(&owner, &request, &id)?;
    let (bound, copy, previous) = match &request.target {
        Route::Tab(tab) => {
            let target = Destination::pin(owner.win, tab).await?;
            target.authorize(ctx).await?;
            let chat = target.owner_route().await?;
            let previous = target.previous(&request.previous_paths);
            (
                Bound::Tab(target, chat.map(Box::new)),
                tab.device.is_some(),
                previous,
            )
        }
        Route::Room(room) => {
            let plan = Plan::pin(ctx, room).await?;
            let previous = plan.previous(&owner, &request.previous_paths)?;
            let copy = plan.remote;
            (Bound::Room(plan), copy, previous)
        }
    };
    let selection = inspect(&source, &request, &id, copy).await?;
    let preview_id = id.clone();
    let (selection, answer) = tokio::task::spawn_blocking(move || {
        let totals = selection
            .as_ref()
            .map(Selection::totals)
            .unwrap_or_default();
        if totals.entries != 0 {
            previous.with_folder(totals).check()?;
        }
        let answer = preview(&preview_id, selection.as_ref(), totals);
        Ok::<_, Refusal>((selection, answer))
    })
    .await
    .map_err(|_| Refusal::Io)??;
    bound.check(ctx).await?;
    let review = Preview {
        bound,
        at: Instant::now(),
        selection,
        previous,
    };
    publish(&owner, &id, review)?;
    Ok(answer)
}

fn publish(owner: &Owner, id: &str, review: Preview) -> Result<()> {
    let mut picks = PICKS.relock();
    let current = matching(&mut picks, owner, id)?
        .current
        .as_mut()
        .ok_or(Refusal::Cancelled)?;
    if !matches!(current.state, State::Scanning) {
        return Err(Refusal::Cancelled);
    }
    current.state = State::Preview(Box::new(review));
    let (owner, id) = (owner.clone(), id.to_owned());
    tokio::spawn(async move {
        tokio::time::sleep(REVIEW_TIME).await;
        if let Ok(pick) = matching(&mut PICKS.relock(), &owner, &id)
            && let Some(Transfer { state, .. }) = &mut pick.current
            && matches!(state, State::Preview(_))
        {
            *state = State::Ended(failed(Refusal::AccessDenied));
        }
    });
    Ok(())
}

enum Completion {
    Tab(Value),
    Room(Box<rooms::Grant>),
}

impl Preview {
    async fn send(
        self,
        source: Source,
        ctx: IpcContext,
        request: Start,
        report: impl Fn(Progress) + Send + Sync,
    ) -> Result<Completion> {
        self.bound.check(&ctx).await?;
        if let Bound::Tab(target, _) = &self.bound {
            target.authorize(&ctx).await?;
        }
        source.check().await?;
        let packed = match self.selection {
            Some(selection) => Some(pack(selection, &ctx.caller, &request, self.previous).await?),
            None if request.secrets.is_empty() => None,
            None => return Err(Refusal::AccessDenied),
        };
        match self.bound {
            Bound::Room(plan) => plan
                .send(&ctx, source, packed, report)
                .await
                .map(Completion::Room),
            Bound::Tab(target, chat) => {
                let Some(packed) = packed else {
                    if target.target.device.is_some() {
                        return Err(Refusal::AccessDenied);
                    }
                    return Ok(Completion::Tab(
                        json!({"phase":"complete","kind":"local","path":source.path,"omitted":Omissions::default()}),
                    ));
                };
                let chat = chat.ok_or(Refusal::AccessDenied)?;
                let totals = packed.offer.totals;
                let (path, omitted) = chat.send(packed, source.name, report).await?;
                target.held().await?;
                target.record(&path, totals);
                Ok(Completion::Tab(remote_copy(path, omitted)))
            }
        }
    }
}

async fn pack(
    selection: Selection,
    caller: &Caller,
    request: &Start,
    previous: Totals,
) -> Result<Packed> {
    selection
        .pack_selected(
            caller,
            &request.id,
            &request.target.destination(),
            &request.secrets,
            previous,
        )
        .await
}

fn remote_copy(path: String, omitted: Omissions) -> Value {
    json!({"phase":"complete","kind":"remote","path":path,"omitted":omitted})
}

#[cfg(test)]
mod tests;
