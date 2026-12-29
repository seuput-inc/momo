//! Device-side tabs use the pinned client of the desktop's own book. Restoring
//! the layout precedes opening that book, so a restore keeps the launch request
//! (including its saved session) until the reconnecting clients exist.
use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{Value, json};

use super::{
    DESKTOP, Desktop, LABELS, no_desktop, on_pool,
    state::{Ctx, Entry, R},
};
use crate::remote::devices::{self, tab::RemoteTab};
use crate::server::Fault;

/// `tab` has already been resolved on this authenticated connection. A browser
/// may supply the path and query of its redirect, never a host or port.
pub(super) async fn sign_in_callback(ctx: &Ctx, tab: &str, params: &Value) -> R<Value> {
    use crate::remotebytes::signin::Callback;
    let invalid = || Fault::invalid_params("Invalid sign-in callback");
    let path = params["path"]
        .as_str()
        .filter(|p| p.starts_with('/') && p.encode_utf16().count() <= 2048)
        .ok_or_else(invalid)?;
    let query = params["query"]
        .as_str()
        .filter(|q| q.encode_utf16().count() <= 16_384)
        .ok_or_else(invalid)?;
    if params.as_object().is_none_or(|p| p.len() != 3) || !params["rtab"].is_string() {
        return Err(invalid());
    }
    let callback = ctx
        .with(|p| {
            let entry = p
                .entry_mut(tab)
                .filter(|e| e.device.is_none() && e.sign_ins > 0)?;
            Callback::claim(&mut entry.sign_in_callback, path, query)
        })
        .ok_or_else(|| {
            Fault::new(
                "sign_in_unavailable",
                "No browser sign-in in this tab waits for that callback",
            )
        })?;
    callback.replay(query.to_owned()).await
}

#[derive(Default)]
pub(super) struct Paired {
    book: Option<u64>,
    pending: HashMap<String, Value>,
}

impl Desktop {
    fn open_paired(&self, id: u64, request: &Value) -> R<u64> {
        let book = devices::instance(id).ok_or_else(no_desktop)?;
        let stored = self.inputs["prefs"]
            .as_str()
            .map(|file| crate::prefs::get(file, "language"))
            .transpose()?
            .flatten();
        let language = match stored.as_ref().and_then(Value::as_str) {
            Some("ko") => "ko",
            Some("en") => "en",
            _ if self.inputs["locale"]
                .as_str()
                .is_some_and(|s| s.to_ascii_lowercase().starts_with("ko")) =>
            {
                "ko"
            }
            _ => "en",
        };
        book.open_paired_tab(DESKTOP, request, &LABELS, language)
    }

    pub(super) fn paired_lane(&mut self, tab: &str, request: &Value) -> R<Value> {
        let handle = if let Some(id) = self.paired.book {
            Some(self.open_paired(id, request)?)
        } else {
            self.paired.pending.insert(tab.into(), request.clone());
            None
        };
        Ok(
            json!({"status":"asleep", "openingRemote":true,"remoteHandle":handle, "botChatId":request["restoredBotId"]}),
        )
    }
}

impl Paired {
    pub(super) fn folder(&self, tab: &str) -> Option<Value> {
        self.pending.get(tab).map(|p| p["cwd"].clone())
    }

    pub(super) fn identity(&self) -> Value {
        self.book
            .and_then(devices::instance)
            .map(|d| json!(d.local_device_id()))
            .unwrap_or_default()
    }
}

pub(crate) async fn connect_restored_tabs(book: u64) -> R<()> {
    on_pool(Some(DESKTOP), move |ctx| {
        Box::pin(async move {
            let ctx = ctx.ok_or_else(no_desktop)?;
            let pending = ctx.with(|p| {
                let desktop = p.desktop.as_mut().ok_or_else(no_desktop)?;
                desktop.paired.book = Some(book);
                Ok::<_, Fault>(std::mem::take(&mut desktop.paired.pending))
            })?;
            for (tab, request) in pending {
                let bound = ctx.with(|p| {
                    let entry = p.entry(&tab)?;
                    let sender = entry.remote_handle.as_ref()?;
                    let desktop = p.desktop.as_ref()?;
                    Some(desktop.open_paired(book, &request).map(|handle| {
                        sender.send_replace(Some(handle));
                        (entry.remote_tab(), entry.full.is_some())
                    }))
                });
                match bound {
                    Some(Ok((Some(peer), shown))) => {
                        peer.set_group_worker(super::session_prefs::blocked(&ctx, &tab));
                        peer.set_shown(shown);
                        if let Some(start) = request.get("start") {
                            start_tab(&peer, "start", start);
                        }
                    }
                    Some(Err(error)) => {
                        // An unpaired host must never turn into a local launch.
                        ctx.with(|p| {
                            if let Some(entry) = p.entry_mut(&tab) {
                                entry.remote_handle = None;
                                entry.status = "error".into();
                                entry.failure =
                                    Some(json!({"code":error.code,"message":error.message}));
                            }
                            if let Some(desktop) = p.desktop.as_mut() {
                                desktop.paired.pending.insert(tab.clone(), request);
                            }
                        });
                        ctx.forward_status(&tab).await?;
                    }
                    _ => {}
                }
            }
            Ok(())
        })
    })
    .await?
}

fn start_tab(peer: &Arc<RemoteTab>, action: &str, item: &Value) {
    let cwd = item["cwd"].as_str().map(str::to_owned);
    let file = item["sessionFile"].as_str().map(str::to_owned);
    if action == "start" && cwd.is_none() && file.is_none() {
        peer.start();
    } else {
        // RemoteTab treats the first restart as an open with a sessionPath.
        peer.restart(cwd, file);
    }
}

pub(super) fn facts(entry: &Entry, peer: &RemoteTab) -> Value {
    json!({"cwd":peer.cwd(),"status":peer.status(),"statusPayload":peer.status_payload(),
        "processAlive":peer.process_alive(),"shared":peer.shared(),"rpc":peer.takes_commands(),
        "botChatId":entry.bot_chat_id,"controlPort":super::desktop_control::PORT})
}

/// Window teardown can reach a remote tab before the pool shuts down. In
/// either order the same approved quit must leave the host's live queue
/// intact. A lost desktop connection is not an instruction to stop work.
pub(super) fn keep_on_host(quitting: bool, pool_ending: bool) -> bool {
    if quitting {
        super::desktop_resume::enabled().unwrap_or_else(|error| {
            eprintln!(
                "momo-core: cannot read resume preference, keeping host work: {}",
                error.message
            );
            true
        })
    } else {
        pool_ending
    }
}

pub(super) async fn ask(ctx: &Ctx, tab: &str, action: &str, item: &Value) -> R<Value> {
    if action == "dispose" {
        let disposal = ctx.with(|p| {
            if let Some(desktop) = p.desktop.as_mut() {
                desktop.paired.pending.remove(tab);
            }
            let handle = (*p.entry_any(tab)?.remote_handle.as_ref()?.borrow())?;
            Some((handle, p.quitting))
        });
        if let Some((handle, quitting)) = disposal {
            devices::tabs::dispose_handle(handle, keep_on_host(quitting, false));
        }
        return Ok(Value::Null);
    }
    let peer = ctx.with(|p| p.entry_any(tab)?.remote_tab());
    let Some(peer) = peer else {
        if action == "start"
            && ctx
                .with(|p| {
                    let desktop = p.desktop.as_mut()?;
                    if desktop.paired.book.is_some() {
                        return None;
                    }
                    let pending = desktop.paired.pending.get_mut(tab)?;
                    pending["start"] = item.clone();
                    p.entry_mut(tab)?.status = "starting".into();
                    Some(())
                })
                .is_some()
        {
            return Ok(Value::Null);
        }
        return Err(Fault::new(
            "remote_offline",
            "The device running this tab is offline",
        ));
    };
    match action {
        "start" | "restart" => {
            peer.set_group_worker(super::session_prefs::blocked(ctx, tab));
            start_tab(&peer, action, item);
            Ok(Value::Null)
        }
        "adoptCwd" => Ok(json!(
            peer.adopt_cwd(item["cwd"].as_str().unwrap_or_default())
        )),
        "rpc" => {
            let command = &item["command"];
            peer.command(command.clone(), item["timeoutMs"].as_f64())
                .await
                .map_err(|error| Fault::new(error.code, error.message))
        }
        _ => Err(no_desktop()),
    }
}

pub(super) fn push(id: u64, item: &Value) {
    let shown = match item["k"].as_str() {
        Some("shown") if item["first"] == true => Some(true),
        Some("unshown") if item["last"] == true => Some(false),
        Some("command") => None,
        _ => return,
    };
    let Some(peer) = super::ctx_of(id)
        .and_then(|ctx| ctx.with(|p| p.entry(item["tab"].as_str()?)?.remote_tab()))
    else {
        return;
    };
    if let Some(shown) = shown {
        peer.set_shown(shown);
    } else if peer.takes_commands() && !peer.offline() {
        let command = item["command"].clone();
        super::spawn(async move {
            let _ = peer.command(command, None).await;
        });
    }
}

/// Only a host receipt closes a card. Lost links leave the question answerable.
pub(super) async fn answer(peer: Arc<RemoteTab>, frame: Value) -> R<()> {
    use crate::remote::devices::tab::SideChannel;
    let fault = |err: crate::remote::devices::tab::LinkError| Fault::new(err.code, err.message);
    match peer.send_side_channel(frame).map_err(fault)? {
        SideChannel::Sending(delivered) => delivered.await.map_err(fault),
        SideChannel::Queued | SideChannel::Dropped => Err(Fault::new(
            "request_closed",
            "The host did not take this answer",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::desktop_resume::test_desktop as desktop;

    #[tokio::test]
    async fn either_quit_order_preserves_the_remote_queue_but_a_tab_close_always_closes() {
        let (profile, _ctx) = desktop();
        assert!(!keep_on_host(false, false));
        assert!(keep_on_host(false, true));
        assert!(keep_on_host(true, false));
        assert!(keep_on_host(true, true));
        let prefs = profile.path().join("prefs.json");
        crate::prefs::set(&prefs.to_string_lossy(), "resumeInterrupted", json!(false)).unwrap();
        assert!(!keep_on_host(true, false));
        assert!(!keep_on_host(true, true));
        assert!(!keep_on_host(false, false));
        assert!(keep_on_host(false, true));
    }

    #[tokio::test]
    async fn paired_callback_is_scoped_to_the_active_login_and_single_use() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let (_profile, ctx) = desktop();
        ctx.with(|p| p.desktop.as_mut().unwrap().saving = false);
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let browser = json!({"rtab":"wire","path":"/cb","query":"code=fixture&state=flow"});
        let request = json!({
            "id":"opening", "type":"extension_ui_request", "method":"open_url",
            "launchUrl":"http://localhost/launch",
            "url":format!("https://auth.example/authorize?state=flow&redirect_uri=http%3A%2F%2F127.0.0.1%3A{port}%2Fcb")
        });
        let payload =
            json!({"request":request, "kinds":crate::remote::devices::tabs::kinds_of(&request)});
        ctx.note_sign_in("held", true, Some(("provider".into(), None)));
        ctx.feed("held", "extensionUi", &payload, false)
            .await
            .unwrap();
        for (field, value) in [
            ("path", "/different"),
            ("query", "state=wrong"),
            ("query", "state=flow&state=other"),
            ("url", "http://localhost:1"),
        ] {
            let mut wrong = browser.clone();
            wrong[field] = json!(value);
            assert!(sign_in_callback(&ctx, "held", &wrong).await.is_err());
        }
        let host = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            assert_eq!(line, "GET /cb?code=fixture&state=flow HTTP/1.1\r\n");
            reader.get_mut().write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 2\r\nConnection: close\r\n\r\nOK"
            ).await.unwrap();
        });
        let reply = sign_in_callback(&ctx, "held", &browser).await.unwrap();
        host.await.unwrap();
        assert_eq!(
            reply,
            json!({"status":200,"contentType":"text/plain","body":"OK"})
        );
        assert!(sign_in_callback(&ctx, "held", &browser).await.is_err());
        ctx.feed("held", "extensionUi", &payload, false)
            .await
            .unwrap();
        ctx.note_sign_in("held", false, Some(("provider".into(), None)));
        assert!(sign_in_callback(&ctx, "held", &browser).await.is_err());
    }

    #[tokio::test]
    async fn paired_restore_keeps_the_saved_file_until_the_book_opens_or_the_tab_closes() {
        use crate::pool::{state::P, windows::Acquire};
        let (_profile, ctx) = desktop();
        ctx.with(|pool| {
            pool.desktop.as_mut().unwrap().saving = false;
            pool.entries.clear();
        });
        ctx.set_window_cwd(&P(json!({"win":6,"register":true,"cwd":"/local"})))
            .unwrap();
        let request = Acquire {
            win: 6,
            tab: "saved".into(),
            cwd: "/remote".into(),
            device: Some("studio".into()),
            session_path: Some("/remote/held.jsonl".into()),
            kind: "agent".into(),
            ..Default::default()
        };
        assert!(ctx.acquire(request, None).await.unwrap().0);
        let row = &ctx.facts(&["saved".into()]).await.unwrap()["saved"];
        assert_eq!(row["cwd"], "/remote");
        assert_eq!(row["status"], "starting");
        ctx.with(|pool| {
            let e = pool.entry("saved").unwrap();
            assert!(e.local_lane.is_none() && e.remote_handle.is_some());
            assert_eq!(e.session_file.as_deref(), Some("/remote/held.jsonl"));
            let pending = &pool.desktop.as_ref().unwrap().paired.pending;
            assert_eq!(
                pending["saved"]["start"]["sessionFile"],
                "/remote/held.jsonl"
            );
        });
        ctx.release("saved").await.unwrap();
        ctx.with(|pool| {
            assert!(
                pool.desktop
                    .as_ref()
                    .unwrap()
                    .paired
                    .folder("saved")
                    .is_none()
            )
        });
    }

    #[tokio::test]
    async fn paired_worker_route_does_not_require_a_local_account() {
        use crate::pool::{state::P, windows::Acquire};
        let (_profile, ctx) = desktop();
        ctx.set_window_cwd(&P(json!({"win":6,"register":true,"cwd":"/local"})))
            .unwrap();
        let route = json!({"role":"review"});
        let request = Acquire {
            win: 6,
            tab: "worker".into(),
            kind: "agent".into(),
            cwd: "/remote".into(),
            device: Some("studio".into()),
            worker_route: Some(route.clone()),
            fresh: true,
            defer_start: true,
            ..Default::default()
        };
        assert!(ctx.acquire(request, None).await.unwrap().0);
        ctx.with(|pool| {
            let pending = &pool.desktop.as_ref().unwrap().paired.pending["worker"];
            assert_eq!(pending["restoredAccount"], json!({"workerRoute":route}));
            assert!(pending.get("start").is_none());
        });
    }
}
