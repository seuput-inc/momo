//! What the tab table does to the world, behind one trait so its rules run against a recording fake in tests.
//!
//! The shell's own driver (`Shell`) reaches the pages the way main's `electron` shim did: each step is the same
//! `view.*`, `win.*`, `wc.*` or `session.*` call, made as a local `host::Call` into `preview::dispatch`, so it waits its
//! turn on the Preview queue in the order it was made and gets the same checks. Pushes go to the window's outbox (an
//! app window) or through the core's router (a paired viewer); what only main can answer still goes to main
//! (`native_sink::request`): a paired tab's relay socket over the link and its port stand-ins.

use super::Tabs;
use crate::registry::Identity;
use crate::wire::WireError;
use serde_json::{Value, json};
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

/// An answer still on its way. The call it answers was already made when this was handed back.
pub(super) type Reply = Pin<Box<dyn Future<Output = Result<Value, WireError>> + Send>>;
/// A slice of work on the table, run on its actor in order.
pub(super) type Job = Box<dyn FnOnce(&mut Tabs) + Send>;

/// An app window that owns a Preview: its window id and its page's identity (a reload is another identity).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct App {
    pub(super) win: u64,
    pub(super) identity: Identity,
}

pub(super) trait Driver: Send + Sync {
    /// Makes the call now (its place in line is taken here); the answer comes later.
    fn call(&self, method: &str, params: Value) -> Reply;
    /// A call whose answer nobody reads; a failure is logged.
    fn post(&self, method: &str, params: Value) {
        let reply = self.call(method, params);
        let method = method.to_owned();
        self.spawn(Box::pin(async move {
            if let Err(error) = reply.await
                && error.code != "gone"
            {
                crate::log::log(
                    "preview.tabs.post",
                    json!({"method":method,"code":error.code,"message":error.message}),
                );
            }
        }));
    }
    /// A new pair of ids for a page the table makes: its view's or offscreen window's, and its contents'.
    fn ids(&self) -> (u64, u64);
    /// Runs `job` on the table after `delay`.
    fn after(&self, delay: Duration, job: Job);
    fn spawn(&self, work: Pin<Box<dyn Future<Output = ()> + Send>>);
    /// `preview:state` to the owner: an app window's renderer (positive) or a paired viewer's window (negative).
    fn push(&self, owner: i64, state: Value);
    /// A question to main (a paired tab's relay socket over the link and its port stand-ins are still main's).
    fn main(&self, method: &str, params: Value) -> Reply;
    fn main_event(&self, name: &str, data: Value);
    /// A question to the core.
    fn core(&self, method: &'static str, params: Value) -> Reply;
    /// One of the core's pushes (the agent's relay socket), in order with the questions.
    fn core_push(&self, method: &'static str, params: Value);
    /// Wall time, epoch milliseconds.
    fn now(&self) -> f64;
    /// The app window whose renderer is `renderer`, while it is a live app page.
    fn app(&self, renderer: u64) -> Option<App>;
    /// Whether `app`'s page is still the document the Preview was made for.
    fn current(&self, app: &App) -> bool;
    /// Device pixels per DIP of the primary screen (offscreen pages paint at it).
    fn host_scale(&self) -> Reply;
}

/// The shell itself.
pub(super) struct Shell;

fn gone() -> WireError {
    WireError::new("gone", "Preview service stopped")
}

impl Driver for Shell {
    fn call(&self, method: &str, params: Value) -> Reply {
        let (send, receive) = tokio::sync::oneshot::channel();
        let call = crate::node_host::Call::local(method, params, move |answer| {
            let _ = send.send(answer.map(|(value, _)| value));
        });
        if let Some(call) = crate::preview::dispatch(call) {
            let message = format!("{} is not a Preview call", call.method);
            call.err("unsupported", message);
        }
        Box::pin(async move { receive.await.unwrap_or_else(|_| Err(gone())) })
    }

    fn ids(&self) -> (u64, u64) {
        crate::runtime()
            .registry
            .lock()
            .expect("registry")
            .native_ids()
    }

    fn after(&self, delay: Duration, job: Job) {
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(delay).await;
            super::run(job);
        });
    }

    fn spawn(&self, work: Pin<Box<dyn Future<Output = ()> + Send>>) {
        tauri::async_runtime::spawn(work);
    }

    fn push(&self, owner: i64, state: Value) {
        if owner > 0 {
            let id = crate::runtime()
                .registry
                .lock()
                .expect("registry")
                .app_document(owner.unsigned_abs());
            if let Some(id) = id {
                crate::page_push::detached(id, super::PREVIEW_STATE, &[state]);
            }
            return;
        }
        viewer_push(json!({"win": owner, "state": state}));
    }

    fn main(&self, method: &str, params: Value) -> Reply {
        let (send, receive) = tokio::sync::oneshot::channel();
        let answer = move |answer| {
            let _ = send.send(answer);
        };
        // Each name main serves is spelled out, so `native_sink`'s ledger sees it.
        match method {
            "previewAgent.link" => {
                crate::native_sink::request("previewAgent.link", params, None, answer)
            }
            "previewTabs.tunnelled" => {
                crate::native_sink::request("previewTabs.tunnelled", params, None, answer)
            }
            _ => {
                let method = method.to_owned();
                return Box::pin(async move {
                    Err(WireError::new(
                        "unsupported",
                        format!("main serves no {method}"),
                    ))
                });
            }
        };
        Box::pin(async move { receive.await.unwrap_or_else(|_| Err(gone())) })
    }

    fn main_event(&self, name: &str, data: Value) {
        match name {
            "previewAgent.send" => crate::native_sink::emit("previewAgent.send", data),
            "previewAgent.close" => crate::native_sink::emit("previewAgent.close", data),
            _ => {}
        }
    }

    fn core(&self, method: &'static str, params: Value) -> Reply {
        let pending = crate::core_ipc::call_method(method, params);
        Box::pin(async move {
            let pending = pending.map_err(core_fault)?;
            tokio::task::spawn_blocking(move || pending.wait_for(Duration::from_secs(10)))
                .await
                .map_err(crate::failed)?
                .map(|value| value.unwrap_or(Value::Null))
                .map_err(core_fault)
        })
    }

    fn core_push(&self, method: &'static str, params: Value) {
        crate::core_ipc::push_method(method, params);
    }

    fn now(&self) -> f64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0.0, |elapsed| elapsed.as_secs_f64() * 1000.0)
    }

    fn app(&self, renderer: u64) -> Option<App> {
        let registry = crate::runtime().registry.lock().expect("registry");
        let page = registry.page(renderer)?;
        (page.kind == crate::registry::Kind::App && page.state == crate::registry::PageState::Live)
            .then_some(())?;
        Some(App {
            win: page.identity.win?,
            identity: page.identity,
        })
    }

    fn current(&self, app: &App) -> bool {
        crate::runtime()
            .registry
            .lock()
            .expect("registry")
            .current(app.identity)
    }

    fn host_scale(&self) -> Reply {
        Box::pin(async {
            crate::preview::primary_scale()
                .await
                .map(|scale| json!(scale))
        })
    }
}

/// A paired viewer's state, through the core's router. When the core is absent or its router does not name the
/// window (the stream fixture runs its router in main), main delivers it. One task sends them in the order they were
/// made and waits for each answer, so a viewer never hears an older state after a newer one.
fn viewer_push(data: Value) {
    static QUEUE: std::sync::OnceLock<tokio::sync::mpsc::UnboundedSender<Value>> =
        std::sync::OnceLock::new();
    let queue = QUEUE.get_or_init(|| {
        let (send, mut receive) = tokio::sync::mpsc::unbounded_channel::<Value>();
        tauri::async_runtime::spawn(async move {
            while let Some(data) = receive.recv().await {
                let delivered =
                    match crate::core_ipc::call_method("preview.viewerState", data.clone()) {
                        Ok(pending) => tokio::task::spawn_blocking(move || {
                            pending.wait_for(Duration::from_secs(10))
                        })
                        .await
                        .is_ok_and(|answer| matches!(answer, Ok(Some(Value::Bool(true))))),
                        Err(_) => false,
                    };
                if !delivered {
                    crate::native_sink::emit("previewTabs.viewerState", data);
                }
            }
        });
        send
    });
    let _ = queue.send(data);
}

fn core_fault(error: Value) -> WireError {
    WireError::new(
        error["code"].as_str().unwrap_or("core_unavailable"),
        error["message"]
            .as_str()
            .unwrap_or("momo-core did not answer"),
    )
}
