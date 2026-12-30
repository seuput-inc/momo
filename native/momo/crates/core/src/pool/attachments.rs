//! Folders that travel between sessions. This file only decides who may send and receive: the
//! transfer itself (`remote/attachments`) is shared with every other way to hand over a folder.
//!
//! A session gives away only what lies in its own working folder, read on its own device, for a
//! call that names it. Both sessions are checked again at every step, so a tab that went on in
//! another conversation neither reads nor receives anything more. Sender and destination come from
//! the pool and the link, never from an argument.
use super::{
    Ctx, DESKTOP, R, no_desktop, on_pool,
    peer::away::{self, Named},
    routes::target_changed,
};
use crate::{
    agent::journal::is_pending_native_id,
    remote::{
        attachments::{
            self as wire, Answer, Command, Delivered, ExportCommand, ExportReply, ExportRequest,
            Exported, Exports, Folders, Offer, Omissions, Packed, Progress, Refusal, Request, Sink,
            Source, Store, Timing,
        },
        devices::host_call::attachment_step,
    },
    server::{Fault, Scope},
    sidecar::LocalLane,
};
use momo_base::relock::Relock;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::HashMap,
    path::PathBuf,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::watch;

pub(super) const RECEIVE: &str = "host.files.attachment";
pub(super) const EXPORT: &str = "host.files.attachmentExport";
/// How often a running call says how far it is.
const TELL_EVERY: Duration = Duration::from_secs(2);

static EXPORTS: LazyLock<Exports> = LazyLock::new(Exports::default);

/// One end of a transfer: a session in its tab, wherever it runs.
struct End {
    tab: String,
    device: Option<String>,
    cwd: Option<String>,
    session: Option<String>,
    bot: Option<String>,
    pin: Pin,
    scope: Scope,
    lane: Option<LocalLane>,
}

/// Names the conversation a step is for. The tab keeps its id when it goes on in another one.
#[derive(Clone)]
struct Pin {
    tab: String,
    rtab: String,
    generation: u64,
    /// The window a person sends from and the bot of its tab, None for any other tab. Both must still fit.
    shown: Option<(i64, Option<String>)>,
}

fn rtab(entry: &super::state::Entry) -> String {
    entry
        .remote_tab()
        .map_or_else(|| entry.tab_id.clone(), |tab| tab.rtab().to_owned())
}

impl Pin {
    /// The name the session's own device knows the tab by now, while it still holds the session.
    async fn held(&self) -> Result<String, Refusal> {
        let pin = self.clone();
        on_pool(Some(DESKTOP), move |ctx| {
            Box::pin(async move {
                ctx?.with(|p| {
                    p.entry(&pin.tab)
                        .filter(|e| {
                            let shown = pin
                                .shown
                                .as_ref()
                                .is_none_or(|(win, bot)| e.shown_in(*win) && e.bot_chat_id == *bot);
                            shown && e.in_session(pin.generation) && !e.hosted_view
                        })
                        .map(rtab)
                })
            })
        })
        .await
        .ok()
        .flatten()
        .ok_or(Refusal::AccessDenied)
    }
}

async fn end(ctx: &Ctx, tab: &Value, expected: &Value) -> R<End> {
    let tab = tab.as_str().ok_or_else(target_changed)?;
    ctx.expect_session(tab, expected).await?;
    ctx.with(|p| {
        let e = p.entry(tab).filter(|e| !e.hosted_view)?;
        Some(End {
            tab: tab.to_owned(),
            device: e.device.clone(),
            cwd: e.cwd.clone(),
            session: e.session_file.clone(),
            bot: e.bot_chat_id.clone(),
            pin: Pin {
                tab: tab.to_owned(),
                rtab: rtab(e),
                generation: e.session_generation,
                shown: None,
            },
            scope: e.session_scope.clone(),
            lane: e.local_lane.clone(),
        })
    })
    .ok_or_else(target_changed)
}

/// A saved conversation outlives its tab. One without a file yet is only as good as the tab.
fn conversation(tab: &str, session: Option<&str>) -> String {
    session
        .filter(|path| !path.is_empty() && !is_pending_native_id(path))
        .map_or_else(|| format!("tab:{tab}"), str::to_owned)
}

impl End {
    /// Opaque on the other device: it says only whether two sends come from the same session.
    fn sender(&self) -> String {
        let session = conversation(&self.tab, self.session.as_deref());
        digest(&json!([self.device, self.bot, session]))
    }
}

fn digest(value: &Value) -> String {
    crate::sha256_hex(value.to_string().as_bytes())
}

fn profile(ctx: &Ctx) -> R<PathBuf> {
    ctx.with(|p| Some(p.desktop.as_ref()?.profile.clone()))
        .ok_or_else(no_desktop)
}

/// Hashing and encoding parts must never hold the hub thread.
fn worker(ctx: &Ctx) -> R<tokio::runtime::Handle> {
    ctx.with(|p| Some(p.desktop.as_ref()?.lane_runtime.clone()))
        .ok_or_else(no_desktop)
}

/// Ends with its caller, which lets the driver tell the receiver.
struct Job<T>(tokio::task::JoinHandle<T>);
impl<T> Drop for Job<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn on_worker<T: Send + 'static>(
    ctx: &Ctx,
    work: impl Future<Output = T> + Send + 'static,
) -> R<T> {
    let mut job = Job(worker(ctx)?.spawn(work));
    (&mut job.0)
        .await
        .map_err(|_| Fault::internal("The attachment task ended early"))
}

fn parse<T: serde::de::DeserializeOwned>(value: &Value) -> R<T> {
    T::deserialize(value).map_err(Fault::invalid_params)
}

#[derive(Clone)]
enum Receiver {
    Here {
        store: Store,
        sender: String,
        destination: String,
        /// None: this computer keeps the copy for a group, whichever tab is open.
        pin: Option<Pin>,
    },
    There {
        device: String,
        sender: String,
        pin: Pin,
    },
}

impl Sink for Receiver {
    async fn ask(&self, request: Request) -> Result<Answer, Refusal> {
        let cancel = matches!(request.command, Command::Cancel);
        let pin = match self {
            Self::Here { pin, .. } => pin.as_ref(),
            Self::There { pin, .. } => Some(pin),
        };
        // A receiver that went away still hears that its unfinished copy is not wanted.
        let rtab = match pin {
            None => String::new(),
            Some(pin) => match pin.held().await {
                Err(_) if cancel => pin.rtab.clone(),
                held => held?,
            },
        };
        match self {
            Self::Here {
                store,
                sender,
                destination,
                ..
            } => Ok(store.answer(sender, destination, request).await),
            Self::There { device, sender, .. } => {
                let params = json!({"rtab":rtab,"from":sender,"request":request});
                let answer = attachment_step(device, RECEIVE, params).await?;
                serde_json::from_value(answer).map_err(|_| Refusal::Integrity)
            }
        }
    }
}

/// The payload's top level, and which of it are single files.
struct Names {
    names: Vec<String>,
    files: Vec<String>,
}

/// What a session on another device sends, read from there part by part. It is never kept here.
struct Fetched {
    device: String,
    pin: Pin,
    paths: Vec<String>,
    id: String,
    timing: Timing,
    offer: Offer,
}

impl Fetched {
    async fn open(
        device: String,
        pin: Pin,
        paths: Vec<String>,
        timing: Timing,
    ) -> Result<(Self, Names), Refusal> {
        let mut source = Self {
            device,
            pin,
            paths,
            id: crate::web::uploads::uuid(),
            timing,
            offer: Offer {
                totals: Default::default(),
                omitted: Default::default(),
                archive_bytes: 0,
                sha256: String::new(),
            },
        };
        let (offer, names) = source.prepare().await?;
        source.offer = offer;
        Ok((source, names))
    }

    async fn ask(&self, command: ExportCommand) -> Result<ExportReply, Refusal> {
        fetch(&self.device, &self.pin, &self.id, command).await
    }

    async fn prepare(&self) -> Result<(Offer, Names), Refusal> {
        let mut lost: Option<Instant> = None;
        loop {
            let paths = self.paths.clone();
            match self.ask(ExportCommand::Prepare { paths }).await {
                Ok(ExportReply::Ready {
                    offer,
                    names,
                    files,
                }) => return Ok((offer, Names { names, files })),
                Ok(ExportReply::Packing) => {
                    lost = None;
                    tokio::time::sleep(self.timing.poll).await;
                }
                Err(Refusal::Disconnected)
                    if lost.get_or_insert_with(Instant::now).elapsed() < self.timing.reconnect =>
                {
                    tokio::time::sleep(self.timing.retry).await;
                }
                Ok(_) => return Err(Refusal::Integrity),
                Err(error) => return Err(error),
            }
        }
    }
}

async fn fetch(
    device: &str,
    pin: &Pin,
    id: &str,
    command: ExportCommand,
) -> Result<ExportReply, Refusal> {
    let rtab = pin.held().await?;
    let request = ExportRequest {
        id: id.to_owned(),
        command,
    };
    let params = json!({"rtab":rtab,"request":request});
    let answer = attachment_step(device, EXPORT, params).await?;
    match serde_json::from_value(answer).map_err(|_| Refusal::Integrity)? {
        ExportReply::Refused { error } => Err(error),
        reply => Ok(reply),
    }
}

impl Drop for Fetched {
    fn drop(&mut self) {
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let (device, pin, id) = (self.device.clone(), self.pin.clone(), self.id.clone());
            runtime.spawn(async move {
                let _ = fetch(&device, &pin, &id, ExportCommand::Release).await;
            });
        }
    }
}

impl Source for Fetched {
    fn offer(&self) -> &Offer {
        &self.offer
    }

    async fn read(&mut self, offset: u64, bytes: usize) -> Result<Vec<u8>, Refusal> {
        let read = || self.ask(ExportCommand::Read { offset });
        let reply = match read().await {
            // That device no longer holds the archive (Momo restarted there). The same folder gives
            // the same archive. A changed one is another transfer, never the rest of this one.
            Err(Refusal::RestartRequired) => {
                if self.prepare().await?.0 != self.offer {
                    return Err(Refusal::SourceChanged);
                }
                read().await?
            }
            reply => reply?,
        };
        reply.part(bytes)
    }
}

/// Why nothing was handed over, and what only the sending session may read about it.
struct Failed {
    error: Refusal,
    note: Option<String>,
}

impl From<Refusal> for Failed {
    fn from(error: Refusal) -> Self {
        Self { error, note: None }
    }
}

struct Handed {
    done: Delivered,
    names: Names,
    note: Option<String>,
}

/// A path on the receiving device, spelled its way.
fn inside(directory: &str, name: &str) -> Result<String, Refusal> {
    let unusable = |text: &str| text.is_empty() || text.chars().any(char::is_control);
    if unusable(directory) || unusable(name) || name.contains(['/', '\\']) || name == ".." {
        return Err(Refusal::Integrity);
    }
    let separator = if directory.starts_with('/') {
        '/'
    } else {
        '\\'
    };
    Ok(format!("{directory}{separator}{name}"))
}

async fn transfer(
    from: Sender,
    to: Receiver,
    paths: Vec<String>,
    destination: String,
    timing: Timing,
    progress: watch::Sender<Progress>,
) -> Result<Handed, Failed> {
    let told = |step| {
        progress.send_replace(step);
    };
    let sender = match &to {
        Receiver::Here { sender, .. } | Receiver::There { sender, .. } => sender.clone(),
    };
    match from {
        Sender::Here(cwd) => {
            let mut folders = Folders::pack(cwd, paths).await.map_err(|unsent| Failed {
                note: named(&unsent),
                error: unsent.error,
            })?;
            let done = wire::deliver(
                &mut folders.packed,
                &to,
                &sender,
                &destination,
                timing,
                told,
            )
            .await?;
            Ok(Handed {
                done,
                names: Names {
                    names: folders.names,
                    files: folders.files,
                },
                note: wire::left_out(&folders.excluded),
            })
        }
        Sender::There(device, pin) => {
            let (mut source, names) = Fetched::open(device, pin, paths, timing).await?;
            let done = wire::deliver(&mut source, &to, &sender, &destination, timing, told).await?;
            Ok(Handed {
                done,
                names,
                note: None,
            })
        }
    }
}

enum Sender {
    Here(PathBuf),
    There(String, Pin),
}

/// The names behind a refusal, when there are any.
fn named(unsent: &wire::Unsent) -> Option<String> {
    (!unsent.problems.is_empty() || !unsent.excluded.is_empty()).then(|| unsent.local_reason())
}

fn refused(failed: Failed) -> Value {
    json!({"ok":false,"error":failed.error.reason(),"note":failed.note,
        "lost":failed.error == Refusal::Disconnected})
}

fn cwd(end: &End) -> Result<PathBuf, Refusal> {
    end.cwd
        .as_deref()
        .map(PathBuf::from)
        .ok_or(Refusal::AccessDenied)
}

/// The folders as their own device names them. Nothing is read beyond opening them.
async fn located(ctx: &Ctx, from: &End, paths: Vec<String>) -> R<Result<Names, Refusal>> {
    if let Some(device) = from.device.clone() {
        let (pin, id) = (from.pin.clone(), crate::web::uploads::uuid());
        return on_worker(ctx, async move {
            match fetch(&device, &pin, &id, ExportCommand::Check { paths }).await? {
                ExportReply::Folders { paths, files } => Ok(Names {
                    names: paths,
                    files,
                }),
                _ => Err(Refusal::Integrity),
            }
        })
        .await;
    }
    let cwd = cwd(from);
    on_worker(ctx, async move { locate(cwd?, paths).await }).await
}

async fn locate(cwd: PathBuf, paths: Vec<String>) -> Result<Names, Refusal> {
    let (mut names, mut files) = (Vec::new(), Vec::new());
    for path in paths {
        let (found, file) = wire::sendable(cwd.clone(), path).await?;
        let found = found
            .into_os_string()
            .into_string()
            .map_err(|_| Refusal::UnsupportedName)?;
        if file {
            files.push(found.clone());
        }
        names.push(found);
    }
    Ok(Names { names, files })
}

/// `{callerTabId, callerExpected, path}`: whether the calling session may hand over this folder.
pub(super) async fn check(ctx: &Ctx, args: &Value) -> R<Value> {
    let from = end(ctx, &args["callerTabId"], &args["callerExpected"]).await?;
    let paths = vec![parse(&args["path"])?];
    Ok(match located(ctx, &from, paths).await? {
        Ok(_) => json!({"ok":true}),
        Err(error) => refused(error.into()),
    })
}

/// `{callerTabId, callerExpected, tabId, expected, paths}`: the folders and files where the receiving
/// session reads them. A session on the same device gets the paths themselves, any other device a
/// permanent copy. Resolves only when everything is there whole.
pub(super) async fn hand_over(ctx: &Ctx, args: &Value) -> R<Value> {
    let from = end(ctx, &args["callerTabId"], &args["callerExpected"]).await?;
    let to = end(ctx, &args["tabId"], &args["expected"]).await?;
    let paths: Vec<String> = parse(&args["paths"])?;
    let result = if from.device == to.device {
        located(ctx, &from, paths)
            .await?
            .map(|found| beside(&found))
            .map_err(Failed::from)
    } else {
        let sender = from.sender();
        let session = conversation(&to.tab, to.session.as_deref());
        let destination = digest(&json!([to.device, session]));
        let receiver = match to.device.clone() {
            None => Receiver::Here {
                store: Store::new(&profile(ctx)?),
                // This computer's own sessions only ever get the paths. The sender is a device.
                sender: json!([from.device, sender]).to_string(),
                destination: session,
                pin: Some(to.pin.clone()),
            },
            Some(device) => Receiver::There {
                device,
                sender,
                pin: to.pin.clone(),
            },
        };
        tokio::select! {
            biased;
            () = to.scope.on_cancel() => return Err(target_changed()),
            sent = carried(ctx, &from, receiver, paths, destination) => {
                sent?.and_then(|handed| landed(&handed))
            }
        }
    };
    // The answer names a place only for the very session that was asked for.
    ctx.expect_session(&to.tab, &args["expected"]).await?;
    Ok(result.unwrap_or_else(refused))
}

/// `{callerTabId, callerExpected, destination, paths, foldersOnly?}`: a permanent copy on this computer that belongs
/// to no session here, for a group this computer keeps. `destination` comes from the group's own
/// record, never from the caller's arguments. The answer also holds what finds the copy again
/// (`Store::delivered`, `Store::repack`): `sender`, `destination` and `id`.
pub(super) async fn keep(ctx: &Ctx, args: &Value) -> R<Value> {
    let from = end(ctx, &args["callerTabId"], &args["callerExpected"]).await?;
    let paths: Vec<String> = parse(&args["paths"])?;
    let place = args["destination"]
        .as_str()
        .filter(|place| !place.is_empty())
        .ok_or_else(|| Fault::invalid_params("Expected the group's destination"))?;
    if args["foldersOnly"] == true {
        match located(ctx, &from, paths.clone()).await? {
            Ok(found) if found.files.is_empty() => {}
            Ok(_) => {
                return Ok(
                    json!({"ok":false,"error":"only a folder can be sent here, not a single file",
                        "note":null,"lost":false}),
                );
            }
            Err(error) => return Ok(refused(error.into())),
        }
    }
    // No session's path reads like this, so neither can stand in for the other.
    let destination = json!(["group", place]).to_string();
    let sender = json!([from.device, from.sender()]).to_string();
    let receiver = Receiver::Here {
        store: Store::new(&profile(ctx)?),
        sender: sender.clone(),
        destination: destination.clone(),
        pin: None,
    };
    let sent = carried(ctx, &from, receiver, paths, destination.clone()).await?;
    ctx.expect_session(&from.tab, &args["callerExpected"])
        .await?;
    Ok(sent
        .and_then(|handed| {
            let mut kept = landed(&handed)?;
            kept["sender"] = json!(sender);
            kept["destination"] = json!(destination);
            kept["directory"] = json!(handed.done.directory);
            kept["omitted"] = json!(handed.done.omitted);
            Ok(kept)
        })
        .unwrap_or_else(refused))
}

fn beside(found: &Names) -> Value {
    let folders: Vec<_> = found
        .names
        .iter()
        .map(|path| {
            let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
            json!({"name":name,"path":path,"sha256":crate::sha256_hex(path.as_bytes()),
                "file":found.files.contains(path)})
        })
        .collect();
    json!({"ok":true,"copied":false,"folders":folders,"bytes":0})
}

/// The transfer of one call. A stop of the call or the end of its session ends it.
async fn carried(
    ctx: &Ctx,
    from: &End,
    to: Receiver,
    paths: Vec<String>,
    destination: String,
) -> R<Result<Handed, Failed>> {
    let source = match from.device.clone() {
        Some(device) => Sender::There(device, from.pin.clone()),
        None => match cwd(from) {
            Ok(cwd) => Sender::Here(cwd),
            Err(error) => return Ok(Err(error.into())),
        },
    };
    let stop = away::current();
    let stopped = async {
        match &stop {
            Some((_, scope)) => scope.on_cancel().await,
            None => std::future::pending().await,
        }
    };
    let (progress, mut seen) = watch::channel(Progress::Packing);
    let work = on_worker(
        ctx,
        transfer(source, to, paths, destination, timing(), progress),
    );
    let telling = async {
        if from.device.is_none()
            && let Some((id, _)) = &stop
            && let Some(lane) = &from.lane
        {
            let mut told = None;
            loop {
                let step = *seen.borrow_and_update();
                if told != Some(step) {
                    told = Some(step);
                    tell(lane, id, &step).await;
                }
                tokio::time::sleep(TELL_EVERY).await;
                if seen.has_changed().is_err() {
                    break;
                }
            }
        }
        std::future::pending::<()>().await;
    };
    tokio::select! {
        biased;
        () = stopped => Ok(Err(Refusal::Cancelled.into())),
        () = from.scope.on_cancel() => Ok(Err(Refusal::Cancelled.into())),
        done = work => done,
        () = telling => unreachable!(),
    }
}

/// Where a person's own send goes: the tab their window shows, a bot's chat or any other, on whichever device it runs. The
/// caller has checked that a person sends, and packs only what that person chose.
#[allow(dead_code, reason = "the composer's folder send (#1328) is the caller")]
pub(crate) struct OwnerTarget {
    receiver: Receiver,
    sender: String,
    destination: String,
}

#[allow(dead_code, reason = "the composer's folder send (#1328) is the caller")]
pub(crate) async fn owner_target(
    win: i64,
    tab: String,
    bot: Option<String>,
    device: Option<String>,
) -> Result<OwnerTarget, Refusal> {
    on_pool(Some(DESKTOP), move |ctx| {
        Box::pin(async move {
            let ctx = ctx.ok_or(Refusal::AccessDenied)?;
            let profile = profile(&ctx).map_err(|_| Refusal::AccessDenied)?;
            ctx.with(|p| {
                let e = p.entry(&tab).filter(|e| {
                    e.shown_in(win) && !e.hosted_view && e.device == device && e.bot_chat_id == bot
                })?;
                let session = conversation(&tab, e.session_file.as_deref());
                let pin = Pin {
                    tab: tab.clone(),
                    rtab: rtab(e),
                    generation: e.session_generation,
                    shown: Some((win, bot.clone())),
                };
                let sender = digest(&json!(["owner", bot]));
                let destination = digest(&json!([device, session]));
                let receiver = match device.clone() {
                    None => Receiver::Here {
                        store: Store::new(&profile),
                        sender: json!(["owner", sender]).to_string(),
                        destination: session,
                        pin: Some(pin),
                    },
                    Some(device) => Receiver::There {
                        device,
                        sender: sender.clone(),
                        pin,
                    },
                };
                Some(OwnerTarget {
                    receiver,
                    sender,
                    destination,
                })
            })
            .ok_or(Refusal::AccessDenied)
        })
    })
    .await
    .map_err(|_| Refusal::AccessDenied)?
}

#[allow(dead_code, reason = "the composer's folder send (#1328) is the caller")]
impl OwnerTarget {
    /// Whether the window still shows that very conversation.
    pub(crate) async fn held(&self) -> Result<(), Refusal> {
        let pin = match &self.receiver {
            Receiver::Here { pin, .. } => pin.as_ref().ok_or(Refusal::AccessDenied)?,
            Receiver::There { pin, .. } => pin,
        };
        pin.held().await.map(drop)
    }

    /// `name` in the finished copy on the tab's device, and how much stayed here. Dropping the call
    /// discards the unfinished copy. The same content sent again finds its own copy.
    pub(crate) async fn send(
        self,
        mut packed: Packed,
        name: String,
        progress: impl Fn(Progress) + Send + Sync,
    ) -> Result<(String, Omissions), Refusal> {
        let done = wire::deliver(
            &mut packed,
            &self.receiver,
            &self.sender,
            &self.destination,
            timing(),
            progress,
        )
        .await?;
        self.held().await?;
        Ok((inside(&done.directory, &name)?, done.omitted))
    }
}

fn landed(handed: &Handed) -> Result<Value, Failed> {
    let done = &handed.done;
    let folders = handed
        .names
        .names
        .iter()
        .map(|name| {
            let path = inside(&done.directory, name)?;
            // One archive holds them all. Each folder still is an attachment of its own.
            let sha256 = digest(&json!([done.sha256, name]));
            Ok(json!({"name":name,"path":path,"sha256":sha256,"file":handed.names.files.contains(name)}))
        })
        .collect::<Result<Vec<_>, Refusal>>()?;
    if folders.is_empty() {
        return Err(Refusal::Integrity.into());
    }
    let left_out = (!done.omitted.is_empty()).then(|| done.omitted.summary());
    Ok(
        json!({"ok":true,"copied":true,"folders":folders,"id":done.id,
        "bytes":done.totals.bytes,"leftOut":left_out,"note":handed.note}),
    )
}

fn timing() -> Timing {
    #[cfg(test)]
    return tests::QUICK;
    #[cfg(not(test))]
    Timing::default()
}

/// What a message named and is about to name again.
#[derive(Serialize, Deserialize)]
struct Place {
    #[serde(rename = "held")]
    path: String,
    /// A finished copy of the store there. Otherwise the sender's own path on that computer.
    copied: bool,
    file: bool,
}

impl Place {
    /// Asked on the computer the path is on. A link never stands in for what was handed over.
    async fn held(self, store: &Store) -> bool {
        let path = PathBuf::from(self.path);
        if self.copied {
            let Some(directory) = path.parent() else {
                return false;
            };
            if !store.holds(directory).await {
                return false;
            }
        }
        wire::in_place(path, self.file).await
    }
}

/// `{tabId, expected, path, copied, file}`: whether what was handed over earlier is still there,
/// before a message that names it is delivered again. It is never sent again from its source.
pub(super) async fn held(ctx: &Ctx, args: &Value) -> R<Value> {
    let to = end(ctx, &args["tabId"], &args["expected"]).await?;
    let named = Place {
        path: parse(&args["path"])?,
        copied: parse(&args["copied"])?,
        file: parse(&args["file"])?,
    };
    let Some(device) = to.device.clone() else {
        let store = Store::new(&profile(ctx)?);
        let held = on_worker(ctx, async move { named.held(&store).await }).await?;
        return Ok(json!({"held":held}));
    };
    let pin = to.pin.clone();
    on_worker(ctx, async move {
        let mut params = json!(named);
        params["rtab"] = json!(pin.held().await?);
        attachment_step(&device, RECEIVE, params).await
    })
    .await?
    .map_err(|error| Fault::new("attachment_unavailable", error.reason()))
}

/// The receiving end, for a session here that an authenticated device views over this link.
pub(super) async fn receive(
    ctx: &Ctx,
    peer: &str,
    tab: &str,
    session: Option<&str>,
    params: &Value,
) -> R<Value> {
    let store = Store::new(&profile(ctx)?);
    if !params["held"].is_null() {
        let named: Place = parse(params)?;
        let held = on_worker(ctx, async move { named.held(&store).await }).await?;
        return Ok(json!({"held":held}));
    }
    let from = params["from"]
        .as_str()
        .filter(|from| crate::remotebytes::artifact::is_sha256(from))
        .ok_or_else(|| Fault::invalid_params("Expected the sending session"))?;
    let request: Request = parse(&params["request"])?;
    let sender = json!([peer, from]).to_string();
    let destination = conversation(tab, session);
    let answer = on_worker(ctx, async move {
        store.answer(&sender, &destination, request).await
    })
    .await?;
    serde_json::to_value(answer).map_err(Fault::internal)
}

/// What stays on this computer, by the view and the folders of the call it is for.
type Notes = HashMap<u64, Vec<(Vec<String>, String)>>;
static NOTES: LazyLock<Mutex<Notes>> = LazyLock::new(Default::default);

pub(super) fn forget(view: u64) {
    NOTES.relock().remove(&view);
}

/// The names left out of the folders this call names, for the answer its own session gets.
pub(super) fn left_here(view: u64, attachments: &[Value]) -> Option<String> {
    let named: Vec<&str> = attachments
        .iter()
        .filter_map(|item| item["path"].as_str())
        .collect();
    let mut notes = NOTES.relock();
    let mine = notes.get_mut(&view)?;
    let mut found = None;
    mine.retain(|(paths, note)| {
        let ours = paths.iter().all(|path| named.contains(&path.as_str()));
        if ours {
            found = Some(note.clone());
        }
        !ours
    });
    found
}

/// The sending end of a session here whose call runs on the device that views it.
pub(super) async fn export(
    ctx: &Ctx,
    view: u64,
    tab: &str,
    cwd: Option<String>,
    params: &Value,
    named: impl Fn(&str) -> Named,
) -> R<Value> {
    let ExportRequest { id, command } = parse(&params["request"])?;
    let scope = view.to_string();
    let paths = match &command {
        ExportCommand::Check { paths } | ExportCommand::Prepare { paths } => Some(paths.clone()),
        ExportCommand::Read { .. } => EXPORTS.paths(&scope, &id),
        ExportCommand::Release => {
            EXPORTS.release(&scope, &id);
            return reply(&ExportReply::Released);
        }
    };
    let Some(paths) = paths else {
        return reply(&Refusal::RestartRequired.into());
    };
    let mut call = None;
    for path in &paths {
        match named(path) {
            Named::Now(id) => call = id.or(call),
            Named::Later => return reply(&Refusal::Disconnected.into()),
            Named::No => {
                EXPORTS.release(&scope, &id);
                return reply(&Refusal::AccessDenied.into());
            }
        }
    }
    let Some(cwd) = cwd.map(PathBuf::from) else {
        return reply(&Refusal::AccessDenied.into());
    };
    let (step, answer) = match command {
        ExportCommand::Check { .. } => {
            let found = on_worker(ctx, locate(cwd, paths)).await?;
            let answer = found.map_or_else(Into::into, |found| ExportReply::Folders {
                paths: found.names,
                files: found.files,
            });
            (None, answer)
        }
        ExportCommand::Prepare { .. } => {
            let kept = paths.clone();
            let note = move |left: Exported| {
                let text = match &left.unsent {
                    Some(unsent) => self::named(unsent),
                    None => wire::left_out(&left.excluded),
                };
                if let Some(text) = text {
                    let mut notes = NOTES.relock();
                    let mine = notes.entry(view).or_default();
                    mine.retain(|(paths, _)| paths != &kept);
                    mine.push((kept, text));
                }
            };
            let work = async move { EXPORTS.prepare(&scope, &id, cwd, paths, note).await };
            (Some(Progress::Packing), on_worker(ctx, work).await?)
        }
        ExportCommand::Read { offset } => {
            let total = EXPORTS.size(&scope, &id).unwrap_or(offset);
            let work = async move { EXPORTS.read(&scope, &id, offset).await };
            let step = Progress::Sending {
                sent: offset,
                total,
            };
            (Some(step), on_worker(ctx, work).await?)
        }
        ExportCommand::Release => unreachable!("answered above"),
    };
    if let (Some(step), Some(call)) = (step, call) {
        tell_soon(ctx, tab, call, step);
    }
    reply(&answer)
}

fn reply(answer: &ExportReply) -> R<Value> {
    serde_json::to_value(answer).map_err(Fault::internal)
}

/// A line under the running tool call. It changes nothing when nobody shows it.
async fn tell(lane: &LocalLane, call: &str, step: &Progress) {
    if let Some(spawn) = lane.local_spawn().await {
        let text = step.text();
        let update = json!({"type":"host_tool_update","id":call,
            "partialResult":{"content":[{"type":"text","text":text}]}});
        let _ = lane.side_channel(update, spawn).await;
    }
}

thread_local! {
    static TOLD: RefCell<HashMap<(String, String), Instant>> = RefCell::default();
}

fn tell_soon(ctx: &Ctx, tab: &str, call: String, step: Progress) {
    let due = TOLD.with_borrow_mut(|told| {
        told.retain(|_, at| at.elapsed() < TELL_EVERY);
        let key = (tab.to_owned(), call.clone());
        !told.contains_key(&key) && told.insert(key, Instant::now()).is_none()
    });
    let lane = ctx.with(|p| p.entry(tab)?.local_lane.clone());
    if let Some(lane) = lane.filter(|_| due) {
        crate::hub::spawn(async move { tell(&lane, &call, &step).await });
    }
}

#[cfg(test)]
#[path = "attachments_tests.rs"]
mod tests;
#[cfg(test)]
pub(crate) use tests::test_folders;
