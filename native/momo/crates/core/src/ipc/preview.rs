//! Preview IPC checks the caller's window and tab before opening a local file, resolving visual views,
//! or forwarding a port on the tab's paired computer. The shell owns profile mutations.
//!
//! - **`preview:open-file`.** The calling window (`local_read_window`) must show the
//!   tab, and the tab must be this computer's (`pool::ipc_workspace`, the pool's own cwd since #400). The file opens as
//!   a visual of the tab through the agent's own `open` (`momo_base::visuals::open_file`, `visual.tool`'s checks,
//!   limits and line of opens), and the window hears `preview:visual` through the core's page pushes
//!   (`crate::pages::send`: a desktop window's outbox in the shell, a paired page through the router), as main's
//!   `webContents.send` did.
//! - **`preview:profiles`.** The service checks the caller and the request (`browsing::profiles_checked`) and a `list`
//!   is its read of the shell's list. `create`, `delete`, `pickExtension` (the folder dialog over the asking window, then the
//!   shell's check and copy), `addExtension`, `discardExtension` and `revokeExtension` are one ask each on the shell's
//!   port (`tauri-shell/src/preview/profiles.rs` `core_ask`), answered on the shell's Preview queue as main's
//!   `previewProfile.*` calls are; the changed list is then read as a `list` is (the shell writes it before it
//!   answers). Before deletion the core also asks the shell's tab table to close the profile's tabs.
//! - **`preview:command`, `preview:page`** (B3-50, #439). The shell's logical tab table (`tauri-shell/src/preview/tabs`)
//!   runs them for the asking window (`local_read_window`: an app page's id or a paired viewer's negative window), with
//!   the core's word on whether its tab is a paired host's (`pool::ipc_workspace`) and a visual's catalog views.
//! - **`gui_visualize`** (B3-53, #444; main's `runVisualizeTool` and `createTabCheck` until here). The desktop's tool
//!   dispatch hands the tab's call over ([`Visualize::run`]) with the tab's omp as the Preview check's judge, while the
//!   judge-assist setting is on ([`TabJudge`]). The core runs the steps
//!   (`momo_base::visuals::tool_step`), asks the shell's tab table about the pages that show the visual
//!   (`previewTabs.visual`: inspect, choose, capture, flag, close), tells the tab's window to reveal it (`preview:visual`)
//!   and runs the check (`momo_base::visuals::check::run`) with the picture held here between capture and judge.
//! - **`preview:stream-poll`, `stream-input`, `stream-dialog`** (B3-48, #436). The tab table names the paired viewer's
//!   shown page (`previewTabs.pageTarget`); the viewer's poll, gestures and dialog answers are then the shell's
//!   stream's (`previewStream.*`, `tauri-shell/src/preview/stream.rs`). A viewer that polls before its panel made its
//!   page is answered empty after `NO_PAGE_RETRY`.

use serde_json::{Value, json};

use super::{Handled, IpcContext, local_read_window, shell_request};
use crate::browsing;
use crate::ipc::fs::Workspace;
use crate::remote::devices::preview as paired;
use crate::server::Fault;
use momo_base::visuals::{TabRequest, tab_views};

/// `PREVIEW_VISUAL` (`src/shared/preview.ts`): the tab's window opens the visual (it shows when the tab is in front).
const PREVIEW_VISUAL: &str = "preview:visual";
/// A background tab has no window revealing the page for it: its capture waits this long for one to appear.
const CHECK_BEHIND_MS: u64 = 400;
/// The Preview check's whole budget after an open, transport included.
const CHECK_TOTAL_MS: u64 = 4000;
/// `PREVIEW_STATE`: a Preview's state to its window.
const PREVIEW_STATE: &str = "preview:state";
const NOT_LOCAL: &str = "Only a tab on this computer shows its files in the Preview";

fn invalid_file() -> Fault {
    Fault::new("invalid_params", "Invalid file")
}

fn user_data(ctx: &IpcContext) -> Result<std::path::PathBuf, Fault> {
    ctx.user_data
        .clone()
        .ok_or_else(|| Fault::new("internal", "momo-core IPC started without userData"))
}

/// The page supplies only a command. A second argument on the shell's ask is exclusively the
/// core's ordered visual views. No renderer-supplied arguments can supply a page URL or partition.
async fn command_args<F>(
    ctx: &IpcContext,
    mut args: Vec<Value>,
    workspace: impl FnOnce(i64, Option<String>) -> F,
) -> Result<Vec<Value>, Fault>
where
    F: Future<Output = Result<Workspace, Fault>>,
{
    args.truncate(1);
    let Some(request) = args.first().filter(|request| {
        matches!(
            request["action"].as_str(),
            Some("openVisual" | "showVisual" | "restoreVisuals")
        )
    }) else {
        return Ok(args);
    };
    let refused = || Fault::new("forbidden", "Visuals are for tabs on this computer");
    let win = local_read_window(ctx).ok_or_else(refused)?;
    let request: TabRequest =
        serde_json::from_value(request.clone()).map_err(Fault::invalid_params)?;
    if request.tab_id.is_empty()
        || !matches!(
            workspace(win, Some(request.tab_id.clone())).await?,
            Workspace::Local(Some(_))
        )
    {
        return Err(refused());
    }
    args.push(tab_views(user_data(ctx)?.join("visuals"), request).await?);
    Ok(args)
}

/// The Preview a call is for: the asking app window's (its page's id) or paired viewer's (its negative window id).
fn owner(ctx: &IpcContext) -> Result<i64, Fault> {
    local_read_window(ctx).ok_or_else(|| Fault::new("forbidden", "Invalid preview owner"))
}

/// Whether the owner's tab `tab` (or its shown tab) runs on a paired host: its loopback addresses stay blocked and its
/// agent's relay crosses the link. A named tab the window does not own counts as remote.
async fn tab_remote(win: i64, tab: Option<String>) -> bool {
    let named = tab.as_deref().is_some_and(|tab| !tab.is_empty());
    match crate::pool::ipc_workspace(win, tab).await {
        Ok(Workspace::Remote { .. }) => true,
        Ok(Workspace::Local(None)) => named,
        Ok(Workspace::Local(Some(_))) => false,
        Err(_) => named,
    }
}

/// Direct core IPC `preview:command`: the shell's tab table runs it (`previewTabs.command`) and answers the window's
/// Preview state. A `newTab` that names a profile opens in its sign-ins, so its caller is held to the profile policy
/// here and the profile is looked up (`profile_ref`); the shell gets its `PreviewProfileRef` (`{id, name}`).
pub(super) fn ipc_command(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let owner = owner(&ctx)?;
        let mut args = command_args(&ctx, args, crate::pool::ipc_workspace).await?;
        let mut request = args.first().cloned().unwrap_or(Value::Null);
        let views = args.get_mut(1).map(Value::take);
        let profile = (request["action"] == "newTab")
            .then(|| request.get("profile").cloned())
            .flatten();
        let _opening = match profile {
            Some(profile) => {
                if let Some(fault) = browsing::profile_refusal(&ctx.caller) {
                    return Err(fault);
                }
                let opening = browsing::PROFILE_TABS.read().await;
                request["profile"] = browsing::profile_ref(&ctx, &profile).await?;
                Some(opening)
            }
            None => None,
        };
        let remote = tab_remote(owner, None).await;
        let tab = request["tabId"].as_str().filter(|tab| !tab.is_empty());
        let named = match tab {
            Some(tab) => tab_remote(owner, Some(tab.to_owned())).await,
            None => remote,
        };
        let mut ask =
            json!({ "owner": owner, "request": request, "remote": remote, "tabRemote": named });
        if let Some(views) = views {
            ask["views"] = views;
        }
        shell_request::<Value>("previewTabs.command", &ask)
            .await
            .map(Some)
    })
}

/// Direct core IPC `preview:page`: the page tools on the window's shown page (`previewTabs.page`).
pub(super) fn ipc_page(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let owner = owner(&ctx)?;
        let request = args.into_iter().next().unwrap_or(Value::Null);
        shell_request::<Value>(
            "previewTabs.page",
            &json!({ "owner": owner, "request": request }),
        )
        .await
        .map(Some)
    })
}

/// Which Preview page `purpose` works on: the shell's tab table answers (`previewTabs.pageTarget`) with the checks
/// main's `savePdf`, `streamCopy` and `streamPdf` made (the caller's own window or paired viewer, a page that is loaded
/// and not crashed, a freed tab woken first). The page's work is then the shell's (`previewPage.*`). `stream` is None
/// while a viewer's panel has not made its page yet (it polls before its first layout).
async fn page_target(
    ctx: &IpcContext,
    purpose: &'static str,
) -> Result<Option<browsing::PageTarget>, Fault> {
    let owner = owner(ctx).map_err(|fault| match purpose {
        "savePdf" => fault,
        _ => Fault::new("forbidden", "No streamed preview page"),
    })?;
    let target: Value = shell_request(
        "previewTabs.pageTarget",
        &json!({ "owner": owner, "purpose": purpose }),
    )
    .await?;
    if target.is_null() {
        return Ok(None);
    }
    serde_json::from_value(target)
        .map(Some)
        .map_err(|_| Fault::new("internal", "Invalid Preview page"))
}

async fn named_page(
    ctx: &IpcContext,
    purpose: &'static str,
) -> Result<browsing::PageTarget, Fault> {
    page_target(ctx, purpose)
        .await?
        .ok_or_else(|| Fault::new("internal", "Invalid Preview page"))
}

async fn stream_page(ctx: &IpcContext) -> Result<Option<u64>, Fault> {
    Ok(page_target(ctx, "stream").await?.map(|target| target.page))
}

/// Shell → core: a paired viewer's Preview state (`preview:state`), through the router as main's
/// `webContents.send` did; and whether an owner's shown tab is a paired host's (for the loopback rule of a navigation
/// its page starts).
/// A paired viewer's Preview state from the shell's tab table, through this core's router. False when the router
/// does not name the window (the stream e2e fixture runs its router in main): the shell then hands it to main.
fn viewer_state(win: i64, state: &Value) -> Result<bool, Fault> {
    if win >= 0 {
        return Err(Fault::invalid_params("not a paired viewer"));
    }
    if !crate::web::router::names(win) {
        return Ok(false);
    }
    crate::pages::send(&[win], PREVIEW_STATE, state);
    Ok(true)
}

/// The Preview check's judge, the tab's own omp: one bridge method (`resources/gui-bridge/modes/judge-assist.ts`) with
/// its params, answered within the time given.
pub(crate) type TabJudge = Box<
    dyn Fn(
            &'static str,
            Value,
            std::time::Duration,
        ) -> futures_util::future::BoxFuture<'static, Result<Value, Fault>>
        + Send
        + Sync,
>;

/// One `gui_visualize` call of a tab on this computer: the tab, its window's page id and its folder, the visuals'
/// folder, the agent's arguments, and the tab's judge when it has one.
pub(crate) struct Visualize {
    pub(crate) dir: std::path::PathBuf,
    pub(crate) tab: String,
    pub(crate) win: i64,
    pub(crate) cwd: String,
    pub(crate) args: Value,
    pub(crate) judge: Option<TabJudge>,
}

/// What the shell's tab table says of the pages showing a visual (`previewTabs.visual`).
async fn visual_pages(op: &str, mut params: Value) -> Result<Value, Fault> {
    params["op"] = json!(op);
    shell_request::<Value>("previewTabs.visual", &params).await
}

impl Visualize {
    /// The text the agent reads and whether it failed: the core checks the arguments, opens and closes visuals and
    /// words every answer. A step that asks to look (`inspect`, `choose`) is answered once more with what was seen, and
    /// that answer is the agent's text alone; an open the Preview check found a problem on is worded once more for that
    /// hint, which follows the open's text.
    pub(crate) async fn run(self) -> Value {
        match self.steps().await {
            Ok(said) => said,
            Err(fault) => json!({"text": fault.message, "isError": true}),
        }
    }

    async fn step(&self, seen: Option<Value>) -> Result<Value, Fault> {
        momo_base::visuals::tool_step(
            self.dir.clone(),
            self.tab.clone(),
            self.cwd.clone(),
            &self.args,
            seen,
        )
        .await
    }

    async fn looked(&self, seen: Value) -> Result<Value, Fault> {
        let said = self.step(Some(seen)).await?;
        Ok(json!({"text": said["text"], "isError": said["isError"] == true}))
    }

    async fn steps(&self) -> Result<Value, Fault> {
        let step = self.step(None).await?;
        if let Some(visual) = step["inspect"].as_str() {
            let page = visual_pages("inspect", json!({ "visual": visual }))
                .await
                .unwrap_or(Value::Null);
            return self.looked(json!({ "page": page })).await;
        }
        if let Some(visual) = step["choose"].as_str() {
            let choice = visual_pages(
                "choose",
                json!({ "visual": visual, "timeoutMs": step["timeoutMs"] }),
            )
            .await
            .unwrap_or_else(|_| json!("closed"));
            return self.looked(json!({ "choice": choice })).await;
        }
        if let Some(visual) = step["reveal"].as_str() {
            // The tab's window opens it when the tab is in front, or when the person goes there.
            crate::pages::send(
                &[self.win],
                PREVIEW_VISUAL,
                &json!({ "tabId": self.tab, "visualId": visual }),
            );
        }
        if let Some(visual) = step["close"].as_str() {
            let _ = visual_pages("close", json!({ "visual": visual })).await;
        }
        let mut text = step["text"].as_str().unwrap_or_default().to_owned();
        let problem = match (step.get("check"), &self.judge) {
            (Some(check), Some(judge)) => self.check(judge, check).await,
            _ => None,
        };
        if let Some(problem) = problem {
            // The core words the check's hint too; it goes under the open's text.
            let hint = self.looked(json!({ "check": problem })).await?;
            text.push('\n');
            text.push_str(hint["text"].as_str().unwrap_or_default());
        }
        Ok(json!({"text": text, "isError": step["isError"] == true}))
    }

    /// The Preview check of the page just opened: what the judge saw on it, `unchecked` when a judge was there but the
    /// page went unjudged, or None (no judge, or nothing seen wrong). Within `CHECK_TOTAL_MS` whatever happens.
    async fn check(&self, judge: &TabJudge, check: &Value) -> Option<&'static str> {
        let visual = check["visual"].as_str()?.to_owned();
        let version = check["version"].as_u64()?;
        let started = momo_base::clock::wall_ms();
        let deadline = started + CHECK_TOTAL_MS;
        let asks = TabCheck {
            judge,
            tab: &self.tab,
            win: self.win,
            visual: &visual,
            version,
            deadline,
            available: std::sync::atomic::AtomicBool::new(false),
            image: std::sync::Mutex::new(None),
        };
        let outcome = tokio::time::timeout(
            std::time::Duration::from_millis(CHECK_TOTAL_MS),
            momo_base::visuals::check::run(
                &asks,
                started,
                deadline,
                check["capture"] != false,
                started,
            ),
        )
        .await;
        let available = asks
            .available
            .load(std::sync::atomic::Ordering::Relaxed)
            .then_some("unchecked");
        if momo_base::clock::wall_ms() >= deadline {
            return available;
        }
        let Ok(outcome) = outcome else {
            return available;
        };
        if let Some(problem @ ("error" | "blank")) = outcome {
            // A quiet notice on the page: what the judge saw.
            let _ = visual_pages(
                "flag",
                json!({ "visual": visual, "version": version, "problem": problem }),
            )
            .await;
        }
        outcome
    }
}

/// The check's asks: the tab's judge, the page's picture from the shell's tab table, kept here.
struct TabCheck<'a> {
    judge: &'a TabJudge,
    tab: &'a str,
    win: i64,
    visual: &'a str,
    version: u64,
    deadline: u64,
    available: std::sync::atomic::AtomicBool,
    image: std::sync::Mutex<Option<Value>>,
}

fn left_until(until: u64) -> Option<u64> {
    Some(until.saturating_sub(momo_base::clock::wall_ms())).filter(|ms| *ms > 0)
}

impl momo_base::visuals::check::CheckAsks for TabCheck<'_> {
    async fn probe(&self, until: u64) -> Result<bool, Fault> {
        let Some(ms) = left_until(until) else {
            return Ok(false);
        };
        let answer = (self.judge)(
            "judge_assist.available",
            json!({}),
            std::time::Duration::from_millis(ms),
        )
        .await?;
        let available = answer["available"] == true && momo_base::clock::wall_ms() < until;
        self.available
            .store(available, std::sync::atomic::Ordering::Relaxed);
        Ok(available)
    }

    async fn capture(&self, until: u64) -> Result<bool, Fault> {
        let Some(ms) = left_until(until) else {
            return Ok(false);
        };
        // The renderer opens the Preview only for the tab in front.
        let in_front = crate::pool::ipc_active_tab_for_window(self.win)
            .await
            .ok()
            .flatten()
            .is_some_and(|active| active == self.tab);
        let image = visual_pages(
            "capture",
            json!({
                "visual": self.visual, "version": self.version, "budgetMs": ms,
                "appearMs": if in_front { ms } else { CHECK_BEHIND_MS },
            }),
        )
        .await
        .unwrap_or(Value::Null);
        let captured = !image.is_null();
        *self.image.lock().expect("check image") = captured.then_some(image);
        Ok(captured)
    }

    async fn judge(&self) -> Result<Value, Fault> {
        let image = self.image.lock().expect("check image").take();
        let (Some(image), Some(ms)) = (image, left_until(self.deadline)) else {
            return Ok(Value::Null);
        };
        // Only the tab's judge receives the pixels.
        (self.judge)(
            "judge_assist.preview_check",
            json!({ "image": image }),
            std::time::Duration::from_millis(ms),
        )
        .await
    }
}

pub(super) fn register(registry: &mut crate::server::Registry) {
    use crate::server::{Reply, at_once};
    #[derive(serde::Deserialize)]
    struct ViewerState {
        win: i64,
        state: Value,
    }
    #[derive(serde::Deserialize)]
    struct Owner {
        owner: i64,
    }
    registry.add("preview.viewerState", |call| {
        at_once(
            call.params::<ViewerState>()
                .and_then(|pushed| viewer_state(pushed.win, &pushed.state))
                .and_then(|delivered| Reply::json(&delivered)),
        )
    });
    #[derive(serde::Deserialize)]
    struct Destination {
        url: String,
    }
    registry.add("preview.tunnelledLoopback", |call| {
        at_once(
            call.params::<Destination>()
                .and_then(|p| Reply::json(&paired::tunnelled_loopback(&p.url))),
        )
    });
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Relay {
        socket: u64,
        owner: i64,
        tab_id: String,
    }
    registry.add("preview.pairedRelayOpen", |call| {
        let pending = call
            .params::<Relay>()
            .and_then(|p| Ok((paired::reserve(p.socket, call.events.clone())?, p)));
        Box::pin(async move {
            let (opening, params) = pending?;
            let Workspace::Remote { device, tab_id } =
                crate::pool::ipc_workspace(params.owner, Some(params.tab_id)).await?
            else {
                return Err(Fault::new(
                    "relay_unavailable",
                    "Agent browsing is not available for this tab",
                ));
            };
            opening.open(&device, tab_id, &call.scope).await?;
            Reply::json(&Value::Null)
        })
    });
    #[derive(serde::Deserialize)]
    struct RelayFrame {
        socket: u64,
        data: String,
    }
    registry.add_push("preview.pairedRelaySend", |push| {
        if let Ok(frame) = serde_json::from_str::<RelayFrame>(push.params.get()) {
            paired::send(frame.socket, frame.data);
        }
    });
    #[derive(serde::Deserialize)]
    struct Close {
        socket: u64,
    }
    registry.add_push("preview.pairedRelayClose", |push| {
        if let Ok(close) = serde_json::from_str::<Close>(push.params.get()) {
            paired::close(close.socket);
        }
    });
    registry.add("preview.ownerRemote", |call| {
        let owner = call.params::<Owner>();
        Box::pin(async move {
            let owner = owner?.owner;
            Reply::json(&tab_remote(owner, None).await)
        })
    });
}

/// A delegated caller retains its selected window, including a paired window registered on the router.
fn host_port_window(ctx: &IpcContext) -> Option<i64> {
    if ctx.caller.native_window == Some(false) && ctx.caller.conn_id.is_none() {
        return ctx.caller.window.filter(|win| {
            (*win > 0 && ctx.caller.device_id.is_none())
                || (*win < 0 && crate::web::router::names(*win))
        });
    }
    local_read_window(ctx)
}

/// Direct core IPC `preview:host-port`. As with the former pool tabTarget call, an empty tab selects the active tab.
pub(super) fn ipc_host_port(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let (tab, port) = browsing::host_port_args(&args)?;
        let not_remote = || {
            Fault::new(
                "port_error",
                "Only a tab on a paired computer needs its server brought here",
            )
        };
        let win = host_port_window(&ctx).ok_or_else(not_remote)?;
        let Workspace::Remote { device, tab_id } =
            crate::pool::ipc_workspace(win, Some(tab)).await?
        else {
            return Err(not_remote());
        };
        Ok(Some(Value::String(paired::host_port(
            &device, tab_id, port,
        )?)))
    })
}

/// Direct core IPC `preview:open-file` `[tabId, file]`.
pub(super) fn ipc_open_file(ctx: IpcContext, args: Vec<Value>) -> Handled {
    let checked = browsing::open_file_args(&args);
    Box::pin(async move {
        let (tab, file) = checked?;
        let win = local_read_window(&ctx).ok_or_else(invalid_file)?;
        let Workspace::Local(Some(cwd)) =
            crate::pool::ipc_workspace(win, Some(tab.clone())).await?
        else {
            return Err(Fault::new("forbidden", NOT_LOCAL));
        };
        let dir = user_data(&ctx)?.join("visuals");
        let visual = momo_base::visuals::open_file(dir, tab.clone(), cwd, &file)
            .await?
            .map_err(|text| Fault::new("invalid_params", text))?;
        crate::pages::send(
            &[win],
            PREVIEW_VISUAL,
            &json!({ "tabId": tab, "visualId": visual }),
        );
        Ok(None)
    })
}

/// Direct core IPC `preview:save-pdf`: main names the window's shown page (`pageTarget`), the shell shows the save
/// dialog over the asking window, prints the page and writes the file (`previewPage.savePdf`). Null when cancelled.
pub(super) fn ipc_save_pdf(ctx: IpcContext, _args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let wc = ctx.caller.window.filter(|wc| *wc > 0);
        let target = named_page(&ctx, "savePdf").await?;
        let wc = wc.ok_or_else(|| Fault::new("forbidden", "Invalid preview owner"))?;
        shell_request::<Value>(
            "previewPage.savePdf",
            &json!({ "wc": wc, "page": target.page, "name": browsing::pdf_name(&target.title) }),
        )
        .await
        .map(Some)
    })
}

/// Direct core IPC `preview:stream-copy`: the paired viewer's shown page's selection, read by the shell.
pub(super) fn ipc_stream_copy(ctx: IpcContext, _args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let target = named_page(&ctx, "streamCopy").await?;
        let text: Value =
            shell_request("previewPage.selection", &json!({ "page": target.page })).await?;
        let text = text.as_str().unwrap_or_default();
        Ok(Some(Value::from(browsing::utf16_prefix(
            text,
            browsing::SELECTION_MAX_CHARS,
        ))))
    })
}

/// Direct core IPC `preview:stream-pdf`: the paired viewer's shown page printed by the shell, `{name, base64}`, within
/// what the link carries.
pub(super) fn ipc_stream_pdf(ctx: IpcContext, _args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let target = named_page(&ctx, "streamPdf").await?;
        let printed: Value =
            shell_request("previewPage.pdf", &json!({ "page": target.page })).await?;
        stream_pdf(&target.title, &printed).map(Some)
    })
}

/// A viewer's poll before its panel made its page is answered empty after this, so it asks again a moment later.
const NO_PAGE_RETRY: std::time::Duration = std::time::Duration::from_millis(500);

fn empty_poll() -> Value {
    json!({ "frame": null, "dialogs": [] })
}

/// Direct core IPC `preview:stream-poll` `[{ack, wait?}]`: main names the viewer's shown page from its tab table and
/// the shell's stream answers the next frame or dialog (`previewStream.poll`, it checks the request). Main never sees
/// the poll itself.
pub(super) fn ipc_stream_poll(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let Some(page) = stream_page(&ctx).await? else {
            tokio::time::sleep(NO_PAGE_RETRY).await;
            return Ok(Some(empty_poll()));
        };
        let request = args.into_iter().next().unwrap_or(Value::Null);
        shell_request::<Value>(
            "previewStream.poll",
            &json!({ "page": page, "request": request }),
        )
        .await
        .map(Some)
    })
}

/// Direct core IPC `preview:stream-input` `[batch]`: the viewer's gestures for its shown page, in order in the shell.
pub(super) fn ipc_stream_input(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let Some(page) = stream_page(&ctx).await? else {
            return Ok(None);
        };
        let batch = args.into_iter().next().unwrap_or(Value::Null);
        shell_request::<Value>(
            "previewStream.input",
            &json!({ "page": page, "batch": batch }),
        )
        .await?;
        Ok(None)
    })
}

/// Direct core IPC `preview:stream-dialog` `[{id, accept, text?}]`: the viewer's answer to its page's dialog.
pub(super) fn ipc_stream_dialog(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let page = stream_page(&ctx)
            .await?
            .ok_or_else(|| Fault::new("gone", "No streamed preview page"))?;
        let answer = args.into_iter().next().unwrap_or(Value::Null);
        shell_request::<Value>(
            "previewStream.dialog",
            &json!({ "page": page, "answer": answer }),
        )
        .await?;
        Ok(None)
    })
}

fn stream_pdf(title: &str, printed: &Value) -> Result<Value, Fault> {
    let base64 = printed["base64"]
        .as_str()
        .ok_or_else(|| Fault::new("internal", "The shell printed no PDF"))?;
    if browsing::base64_bytes(base64) > browsing::PDF_MAX_BYTES {
        return Err(Fault::new(
            "too_large",
            "The page's PDF is too large to send over this link",
        ));
    }
    Ok(json!({ "name": format!("{}.pdf", browsing::pdf_name(title)), "base64": base64 }))
}

/// The shell's ask for a checked profile change: its method and arguments.
fn shell_change(request: &Value, wc: i64) -> Option<(&'static str, Value)> {
    let field = |key: &str| request[key].clone();
    Some(match request["action"].as_str()? {
        "create" => ("previewProfile.create", json!({ "name": field("name") })),
        "delete" => ("previewProfile.delete", json!({ "id": field("id") })),
        "pickExtension" => (
            "previewProfile.pickExtension",
            json!({ "profile": field("profile"), "wc": wc }),
        ),
        "addExtension" => (
            "previewProfile.commitExtension",
            json!({ "profile": field("profile"), "token": field("token"), "consent": field("consent") }),
        ),
        "discardExtension" => (
            "previewProfile.discardExtension",
            json!({ "profile": field("profile"), "token": field("token") }),
        ),
        "revokeExtension" => (
            "previewProfile.revokeExtension",
            json!({ "profile": field("profile"), "key": field("key") }),
        ),
        _ => return None,
    })
}

/// Direct core IPC `preview:profiles`.
pub(super) fn ipc_profiles(ctx: IpcContext, args: Vec<Value>) -> Handled {
    let checked = browsing::profiles_checked(&ctx, &args);
    Box::pin(async move {
        let request = checked?;
        if request["action"] == "list" {
            return browsing::profiles_list(&ctx).await.map(Some);
        }
        // `profiles_checked` held the caller to this computer's own window: a positive webContents id.
        let wc = ctx.caller.window.unwrap_or_default();
        let (method, ask) = shell_change(&request, wc)
            .ok_or_else(|| Fault::new("invalid_params", "Invalid Preview profiles request"))?;
        let _deleting = if request["action"] == "delete" {
            let guard = browsing::PROFILE_TABS.write().await;
            shell_request::<Value>(
                "previewTabs.closeProfileTabs",
                &json!({ "id": request["id"] }),
            )
            .await?;
            Some(guard)
        } else {
            None
        };
        if request["action"] == "pickExtension" {
            // No folder dialog for a profile that is not there; a cancelled dialog is null, else the review.
            browsing::profile_ref(&ctx, &request["profile"]).await?;
            return shell_request::<Value>(method, &ask).await.map(Some);
        }
        shell_request::<Value>(method, &ask).await?;
        browsing::profiles_list(&ctx).await.map(Some)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::Caller;
    use crate::server::Events;

    const WORK: &str = "0123456789abcdef0123456789abcdef";
    const TOKEN: &str = "abcdefabcdefabcdefabcdefabcdefab";

    fn own_window(user_data: Option<&std::path::Path>) -> IpcContext {
        IpcContext {
            caller: Caller {
                key: "w5".into(),
                window: Some(5),
                conn_id: None,
                device_id: None,
                schedule_reservation_id: None,
                native_window: None,
            },
            user_data: user_data.map(std::path::Path::to_path_buf),
        }
    }

    #[test]
    fn a_viewers_state_is_refused_for_a_desktop_window_and_left_to_main_when_no_router_names_it() {
        let state = serde_json::json!({"url": "http://127.0.0.1:1/"});
        assert!(viewer_state(5, &state).is_err());
        assert!(!viewer_state(-987_654, &state).unwrap());
    }

    #[tokio::test]
    async fn visual_commands_only_send_catalog_views_after_the_window_owns_the_local_tab() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let ctx = own_window(Some(dir.path()));

        let cwd = dir.path().to_str().unwrap().to_owned();
        std::fs::write(dir.path().join("page.html"), "Visual").unwrap();
        let visual = momo_base::visuals::open_file(
            dir.path().join("visuals"),
            "source".into(),
            cwd.clone(),
            "page.html",
        )
        .await
        .unwrap()
        .unwrap();
        let open = json!({"action":"openVisual","tabId":"dest","visualId":visual, "dir":"/unused"});
        let restore = json!({"action":"restoreVisuals","tabId":"dest"});
        let forged = json!([{"url": "file:///unused", "session": "web"}]);
        let local = |win, tab: Option<String>| {
            assert_eq!(win, 5);
            assert_eq!(tab.as_deref(), Some("dest"));
            std::future::ready(Ok(Workspace::Local(Some(cwd.clone()))))
        };

        // A missing tab (including one in a different window) or a paired host tab cannot change membership.
        for target in [
            Workspace::Local(None),
            Workspace::Remote {
                device: "host".into(),
                tab_id: "dest".into(),
            },
        ] {
            let fault = command_args(&ctx, vec![open.clone(), forged.clone()], |_, _| {
                std::future::ready(Ok(target))
            })
            .await
            .unwrap_err();
            assert_eq!(fault.code, "forbidden");
        }
        let mut paired_as_desktop = ctx.clone();
        paired_as_desktop.caller.conn_id = Some("peer".into());
        let fault = command_args(&paired_as_desktop, vec![open.clone()], |_, _| async {
            panic!("foreign caller reached the pool")
        })
        .await
        .unwrap_err();
        assert_eq!(fault.code, "forbidden");
        let empty = command_args(&ctx, vec![restore.clone(), forged.clone()], local)
            .await
            .unwrap();
        assert_eq!(empty, vec![restore.clone(), json!([])]);

        let shown = command_args(&ctx, vec![open.clone(), forged.clone()], local)
            .await
            .unwrap();
        assert_eq!(shown[0], open);
        assert_eq!(shown[1][0]["view"]["id"], visual);
        assert_eq!(shown[1][0]["session"], "visual");
        assert!(
            shown[1][0]["url"]
                .as_str()
                .unwrap()
                .starts_with("omp-visual://")
        );
        assert_eq!(
            command_args(&ctx, vec![restore], local).await.unwrap()[1],
            shown[1]
        );

        let ordinary = json!({"action":"reload"});
        assert_eq!(
            command_args(&ctx, vec![ordinary.clone(), forged], |_, _| async {
                panic!("ordinary command read the pool")
            })
            .await
            .unwrap(),
            vec![ordinary]
        );
    }

    /// The next ask on `frames`: its number and arguments, of `method`.
    async fn asked(
        frames: &mut tokio::sync::mpsc::UnboundedReceiver<crate::wire::Frame>,
        method: &str,
    ) -> (u64, Value) {
        let frame = frames.recv().await.unwrap();
        let request: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(request["event"], "port");
        assert_eq!(request["data"]["method"], method);
        (
            request["data"]["ask"].as_u64().unwrap(),
            request["data"]["args"].clone(),
        )
    }

    #[tokio::test]
    async fn gui_visualize_looks_at_the_shells_pages_and_judges_the_opened_version() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("page.html"), "<title>One</title>").unwrap();
        let (shell, _out, mut frames) = Events::capture();
        crate::ipc::windows::SHELL.send_replace(None);
        crate::ipc::windows::attach(&shell).unwrap();
        let port = crate::ipc::windows::SHELL.borrow().clone().unwrap();
        let call = |args: Value| Visualize {
            dir: dir.path().join("visuals"),
            tab: "t".into(),
            win: 5,
            cwd: dir.path().to_string_lossy().into_owned(),
            args,
            judge: None,
        };
        let (main, _main_out, mut judge_frames) = Events::capture();
        // The tab's omp, its answers given by the test.
        let judge_port = crate::ports::Port::open(&main, 9_440_001, ()).unwrap();
        let judge = || -> TabJudge {
            let port = std::sync::Arc::clone(&judge_port);
            Box::new(move |method, params, limit| {
                let port = std::sync::Arc::clone(&port);
                Box::pin(async move {
                    let args = json!({"params": params, "ms": limit.as_millis() as u64});
                    Ok(port.ask(method, &args).await?)
                })
            })
        };

        // An open without a judge asks nothing of the pages.
        let opened = call(json!({"action": "open", "target": "page.html"}))
            .run()
            .await;
        assert_eq!(opened["isError"], false, "{opened}");
        let text = opened["text"].as_str().unwrap();
        let visual = text.split("visual ").nth(1).unwrap()[..16].to_owned();
        assert!(frames.try_recv().is_err());

        // A look is the shell's page, worded by the core.
        let looking = {
            let look = call(json!({"action": "check", "visual": visual}));
            tokio::spawn(look.run())
        };
        let (ask, args) = asked(&mut frames, "previewTabs.visual").await;
        assert_eq!(args, json!({"visual": visual, "op": "inspect"}));
        crate::ports::apply_answer(
            &port,
            ask,
            Ok(r#"{"title":"One","url":"omp-visual://x","loading":false,"problems":[]}"#),
        );
        let looked = looking.await.unwrap();
        assert!(looked["text"].as_str().unwrap().starts_with("Title: One"));

        // Opening the page again checks it: the tab's judge is there, the shell's picture of version 1 is judged blank,
        // the page is flagged and the agent reads the hint.
        let reopened = |judge| {
            tokio::spawn(
                Visualize {
                    judge: Some(judge),
                    ..call(json!({"action": "open", "target": "page.html"}))
                }
                .run(),
            )
        };
        let checking = reopened(judge());
        let (ask, probe) = asked(&mut judge_frames, "judge_assist.available").await;
        assert!(probe["ms"].as_u64().unwrap() <= 1500);
        crate::ports::apply_answer(&judge_port, ask, Ok(r#"{"available":true}"#));
        let (ask, capture) = asked(&mut frames, "previewTabs.visual").await;
        assert_eq!(capture["op"], "capture");
        assert_eq!(capture["version"], 1);
        // No pool here names the tab in front: a background tab's shorter wait.
        assert_eq!(capture["appearMs"], CHECK_BEHIND_MS);
        crate::ports::apply_answer(&port, ask, Ok(r#"{"data":"cG5n","mimeType":"image/png"}"#));
        let (ask, judged) = asked(&mut judge_frames, "judge_assist.preview_check").await;
        assert_eq!(
            judged["params"],
            json!({"image": {"data": "cG5n", "mimeType": "image/png"}})
        );
        crate::ports::apply_answer(&judge_port, ask, Ok(r#"{"judged":true,"problem":"blank"}"#));
        let (ask, flag) = asked(&mut frames, "previewTabs.visual").await;
        assert_eq!(
            flag,
            json!({"visual": visual, "version": 1, "problem": "blank", "op": "flag"})
        );
        crate::ports::apply_answer(&port, ask, Ok("null"));
        let said = checking.await.unwrap();
        let text = said["text"].as_str().unwrap();
        assert!(text.contains("version 1 (unchanged)"), "{text}");
        assert!(
            text.contains("Preview check: the page looks blank"),
            "{text}"
        );

        // A page the shell could not capture is unchecked, and the judge never sees it.
        let checking = reopened(judge());
        let (ask, _) = asked(&mut judge_frames, "judge_assist.available").await;
        crate::ports::apply_answer(&judge_port, ask, Ok(r#"{"available":true}"#));
        let (ask, _) = asked(&mut frames, "previewTabs.visual").await;
        crate::ports::apply_answer(&port, ask, Ok("null"));
        let said = checking.await.unwrap();
        assert!(
            said["text"]
                .as_str()
                .unwrap()
                .contains("Preview check: could not check the page in time"),
            "{said}"
        );
        assert!(judge_frames.try_recv().is_err());

        // No native judge: the open reads as before and the page is not captured.
        let checking = reopened(judge());
        let (ask, _) = asked(&mut judge_frames, "judge_assist.available").await;
        crate::ports::apply_answer(&judge_port, ask, Ok(r#"{"available":false}"#));
        let said = checking.await.unwrap();
        assert!(!said["text"].as_str().unwrap().contains("Preview check"));
        assert!(frames.try_recv().is_err());
        judge_port.close();
        crate::ipc::windows::SHELL.send_replace(None);
    }

    #[test]
    fn a_streamed_pdf_is_named_after_its_page_and_held_to_the_links_size() {
        assert_eq!(
            stream_pdf("Docs: home", &json!({"base64": "AA=="})).unwrap(),
            json!({"name": "Docs  home.pdf", "base64": "AA=="})
        );
        let big = "A".repeat((browsing::PDF_MAX_BYTES / 3 + 1) * 4);
        assert_eq!(
            stream_pdf("x", &json!({ "base64": big })).unwrap_err().code,
            "too_large"
        );
        assert_eq!(stream_pdf("x", &json!(null)).unwrap_err().code, "internal");
    }

    #[test]
    fn each_change_is_the_shells_own_call() {
        let cases = [
            (
                json!({"action": "create", "name": "Work"}),
                Some(("previewProfile.create", json!({"name": "Work"}))),
            ),
            (
                json!({"action": "pickExtension", "profile": WORK}),
                Some((
                    "previewProfile.pickExtension",
                    json!({"profile": WORK, "wc": 5}),
                )),
            ),
            (
                json!({"action": "addExtension", "profile": WORK, "token": TOKEN, "consent": true}),
                Some((
                    "previewProfile.commitExtension",
                    json!({"profile": WORK, "token": TOKEN, "consent": true}),
                )),
            ),
            (
                json!({"action": "discardExtension", "profile": WORK, "token": TOKEN}),
                Some((
                    "previewProfile.discardExtension",
                    json!({"profile": WORK, "token": TOKEN}),
                )),
            ),
            (
                json!({"action": "revokeExtension", "profile": WORK, "key": TOKEN}),
                Some((
                    "previewProfile.revokeExtension",
                    json!({"profile": WORK, "key": TOKEN}),
                )),
            ),
            (
                json!({"action": "delete", "id": WORK}),
                Some(("previewProfile.delete", json!({"id": WORK}))),
            ),
            (json!({"action": "list"}), None),
        ];
        for (request, expected) in cases {
            assert_eq!(shell_change(&request, 5), expected, "{request}");
        }
    }

    #[tokio::test]
    async fn profile_changes_ask_the_shell_and_answer_the_changed_list() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        let user_data = tempfile::tempdir().unwrap();
        std::fs::create_dir(user_data.path().join("preview-profiles")).unwrap();
        let registry = user_data.path().join("preview-profiles/profiles.json");
        std::fs::write(
            &registry,
            json!({"version": 1, "profiles": [
                {"id": WORK, "name": "Work", "created": 1, "deleting": false, "extensions": []},
            ]})
            .to_string(),
        )
        .unwrap();
        let (shell, _out, mut frames) = Events::capture();
        crate::ipc::windows::SHELL.send_replace(None);

        // No shell: the change fails at once and nothing is asked.
        let fault = ipc_profiles(
            own_window(Some(user_data.path())),
            vec![json!({"action": "create", "name": "Home"})],
        )
        .await
        .unwrap_err();
        assert_eq!(fault.code, "shell_unavailable");

        crate::ipc::windows::attach(&shell).unwrap();
        let port = crate::ipc::windows::SHELL.borrow().clone().unwrap();
        async fn next_ask(
            frames: &mut tokio::sync::mpsc::UnboundedReceiver<crate::wire::Frame>,
            method: &str,
            args: Value,
        ) -> u64 {
            let frame = frames.recv().await.unwrap();
            let request: Value = serde_json::from_slice(frame.parts().0).unwrap();
            assert_eq!(request["event"], "port");
            assert_eq!(request["data"]["method"], method);
            assert_eq!(request["data"]["args"], args);
            request["data"]["ask"].as_u64().unwrap()
        }

        // A create: the shell's call, then the list the shell wrote.
        let created = tokio::spawn(ipc_profiles(
            own_window(Some(user_data.path())),
            vec![json!({"action": "create", "name": " Home "})],
        ));
        let ask = next_ask(
            &mut frames,
            "previewProfile.create",
            json!({"name": "Home"}),
        )
        .await;
        std::fs::write(
            &registry,
            json!({"version": 1, "profiles": [
                {"id": WORK, "name": "Work", "created": 1, "deleting": false, "extensions": []},
                {"id": TOKEN, "name": "Home", "created": 2, "deleting": false, "extensions": []},
            ]})
            .to_string(),
        )
        .unwrap();
        crate::ports::apply_answer(&port, ask, Ok(r#"{"profile":{}}"#));
        let listed = created.await.unwrap().unwrap().unwrap();
        assert_eq!(listed[1]["name"], "Home");

        // A pick for a listed profile: the shell's dialog over the asking page, its review the answer.
        let picked = tokio::spawn(ipc_profiles(
            own_window(Some(user_data.path())),
            vec![json!({"action": "pickExtension", "profile": WORK})],
        ));
        let ask = next_ask(
            &mut frames,
            "previewProfile.pickExtension",
            json!({"profile": WORK, "wc": 5}),
        )
        .await;
        crate::ports::apply_answer(&port, ask, Ok("null"));
        assert_eq!(picked.await.unwrap().unwrap(), Some(Value::Null));

        // A pick for a profile not listed shows no dialog.
        let fault = ipc_profiles(
            own_window(Some(user_data.path())),
            vec![json!({"action": "pickExtension", "profile": "cccccccccccccccccccccccccccccccc"})],
        )
        .await
        .unwrap_err();
        assert_eq!(fault.message, "Unknown Preview profile");

        // The shell's tab table closes the profile's tabs first. A failed close ends the request before any change
        // to the profile.
        for closed in [false, true] {
            let deleting = tokio::spawn(ipc_profiles(
                own_window(Some(user_data.path())),
                vec![json!({"action": "delete", "id": WORK})],
            ));
            let ask = next_ask(
                &mut frames,
                "previewTabs.closeProfileTabs",
                json!({"id": WORK}),
            )
            .await;
            if !closed {
                crate::ports::apply_answer(&port, ask, Err(("close failed", None)));
                assert_eq!(deleting.await.unwrap().unwrap_err().message, "close failed");
                assert!(frames.try_recv().is_err());
                continue;
            }
            crate::ports::apply_answer(&port, ask, Ok("null"));
            let ask = next_ask(&mut frames, "previewProfile.delete", json!({"id": WORK})).await;
            assert!(browsing::PROFILE_TABS.try_read().is_err());
            let opening = tokio::spawn(ipc_command(
                own_window(Some(user_data.path())),
                vec![json!({"action": "newTab", "profile": WORK})],
            ));
            std::fs::write(&registry, r#"{"version":1,"profiles":[]}"#).unwrap();
            crate::ports::apply_answer(&port, ask, Ok("{}"));
            assert_eq!(deleting.await.unwrap().unwrap(), Some(json!([])));
            assert_eq!(
                opening.await.unwrap().unwrap_err().message,
                "Unknown Preview profile"
            );
            assert!(frames.try_recv().is_err());
        }

        // The shell's refusal is the page's.
        let revoked = tokio::spawn(ipc_profiles(
            own_window(Some(user_data.path())),
            vec![json!({"action": "revokeExtension", "profile": WORK, "key": TOKEN})],
        ));
        let ask = next_ask(
            &mut frames,
            "previewProfile.revokeExtension",
            json!({"profile": WORK, "key": TOKEN}),
        )
        .await;
        crate::ports::apply_answer(&port, ask, Err(("unknown extension", Some("invalid"))));
        assert!(revoked.await.unwrap().is_err());

        // A paired page never reaches the shell.
        let mut paired = own_window(Some(user_data.path()));
        paired.caller.conn_id = Some("9".into());
        let fault = ipc_profiles(paired, vec![json!({"action": "create", "name": "X"})])
            .await
            .unwrap_err();
        assert_eq!(fault.code, "forbidden");
        assert!(frames.try_recv().is_err());
        crate::ipc::windows::SHELL.send_replace(None);
    }

    #[tokio::test]
    async fn a_viewers_stream_is_asked_of_the_shell_once_its_tab_table_names_the_page() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        let (shell, _out, mut frames) = Events::capture();
        crate::ipc::windows::SHELL.send_replace(None);
        crate::ipc::windows::attach(&shell).unwrap();
        let port = crate::ipc::windows::SHELL.borrow().clone().unwrap();
        async fn next(
            frames: &mut tokio::sync::mpsc::UnboundedReceiver<crate::wire::Frame>,
        ) -> Value {
            serde_json::from_slice(frames.recv().await.unwrap().parts().0).unwrap()
        }
        let viewer = own_window(None);
        let (channels, requests): (Vec<Handled>, _) = (
            vec![
                ipc_stream_poll(viewer.clone(), vec![json!({"ack": 3, "wait": 100})]),
                ipc_stream_input(viewer.clone(), vec![json!([{"t": "pinch", "scale": 2}])]),
                ipc_stream_dialog(viewer.clone(), vec![json!({"id": 1, "accept": false})]),
            ],
            [
                (
                    "previewStream.poll",
                    json!({"page": 41, "request": {"ack": 3, "wait": 100}}),
                    r#"{"frame":null,"dialogs":[{"id":1}]}"#,
                    Some(json!({"frame": null, "dialogs": [{"id": 1}]})),
                ),
                (
                    "previewStream.input",
                    json!({"page": 41, "batch": [{"t": "pinch", "scale": 2}]}),
                    "null",
                    None,
                ),
                (
                    "previewStream.dialog",
                    json!({"page": 41, "answer": {"id": 1, "accept": false}}),
                    "null",
                    None,
                ),
            ],
        );
        for (channel, (method, args, answer, expected)) in channels.into_iter().zip(requests) {
            let asked = tokio::spawn(channel);
            // The tab table only names the page; the viewer's request itself is the stream's.
            let named = next(&mut frames).await;
            assert_eq!(named["data"]["method"], "previewTabs.pageTarget");
            assert_eq!(
                named["data"]["args"],
                json!({"owner": 5, "purpose": "stream"})
            );
            crate::ports::apply_answer(
                &port,
                named["data"]["ask"].as_u64().unwrap(),
                Ok(r#"{"page":41,"title":""}"#),
            );
            let frame = next(&mut frames).await;
            assert_eq!(frame["data"]["method"], method);
            assert_eq!(frame["data"]["args"], args);
            crate::ports::apply_answer(&port, frame["data"]["ask"].as_u64().unwrap(), Ok(answer));
            assert_eq!(asked.await.unwrap().unwrap(), expected);
        }
        // Before the viewer's panel made its page: an empty answer a moment later, and nothing asked of the stream.
        let early = tokio::spawn(ipc_stream_poll(viewer.clone(), vec![json!({"ack": null})]));
        let named = next(&mut frames).await;
        crate::ports::apply_answer(&port, named["data"]["ask"].as_u64().unwrap(), Ok("null"));
        assert_eq!(early.await.unwrap().unwrap(), Some(empty_poll()));
        assert!(frames.try_recv().is_err());

        // A command, a page request and a PDF's page are the tab table's too, for the asking window.
        let commanded = tokio::spawn(ipc_command(
            viewer.clone(),
            vec![json!({"action": "reload"}), json!("extra")],
        ));
        let asked = next(&mut frames).await;
        assert_eq!(asked["data"]["method"], "previewTabs.command");
        assert_eq!(asked["data"]["args"]["owner"], 5);
        assert_eq!(
            asked["data"]["args"]["request"],
            json!({"action": "reload"})
        );
        assert!(asked["data"]["args"].get("views").is_none());
        crate::ports::apply_answer(
            &port,
            asked["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"url":""}"#),
        );
        assert_eq!(commanded.await.unwrap().unwrap(), Some(json!({"url": ""})));
        let paged = tokio::spawn(ipc_page(viewer.clone(), vec![json!({"action": "cancel"})]));
        let asked = next(&mut frames).await;
        assert_eq!(asked["data"]["method"], "previewTabs.page");
        assert_eq!(
            asked["data"]["args"],
            json!({"owner": 5, "request": {"action": "cancel"}})
        );
        crate::ports::apply_answer(&port, asked["data"]["ask"].as_u64().unwrap(), Ok("null"));
        assert_eq!(paged.await.unwrap().unwrap(), Some(Value::Null));
        let mut stranger = viewer.clone();
        stranger.caller.conn_id = Some("9".into());
        assert_eq!(
            ipc_page(stranger, vec![]).await.unwrap_err().code,
            "forbidden"
        );
        assert!(frames.try_recv().is_err());
        crate::ipc::windows::SHELL.send_replace(None);
    }

    #[tokio::test]
    async fn host_port_requires_the_callers_window_before_resolving_the_tab() {
        let mut ctx = own_window(None);
        assert_eq!(host_port_window(&ctx), Some(5));
        ctx.caller.native_window = Some(false);
        assert_eq!(host_port_window(&ctx), Some(5));
        ctx.caller.device_id = Some("paired".into());
        assert_eq!(host_port_window(&ctx), None);
        ctx.caller.conn_id = Some("phone".into());
        ctx.caller.native_window = None;
        assert_eq!(host_port_window(&ctx), None);
        let error = ipc_host_port(ctx, vec![json!("tab"), json!(3000)])
            .await
            .unwrap_err();
        assert_eq!(
            error.message,
            "Only a tab on a paired computer needs its server brought here"
        );
    }

    #[tokio::test]
    async fn open_file_refuses_before_any_open() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        let user_data = tempfile::tempdir().unwrap();
        // Malformed arguments, and a caller with no window of its own.
        for args in [vec![], vec![json!(""), json!("index.html")]] {
            let fault = ipc_open_file(own_window(Some(user_data.path())), args)
                .await
                .unwrap_err();
            assert_eq!(fault.message, "Invalid file");
        }
        let mut no_window = own_window(Some(user_data.path()));
        no_window.caller.window = None;
        let fault = ipc_open_file(no_window, vec![json!("tab-1"), json!("index.html")])
            .await
            .unwrap_err();
        assert_eq!(fault.message, "Invalid file");
        assert!(!user_data.path().join("visuals").exists());
    }
}
