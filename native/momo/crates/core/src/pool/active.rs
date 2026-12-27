//! A page reads its own window's selected entry. A project picker can outlive that selection,
//! so it applies only to the original entry, even when the tab id was subsequently reused.

use std::path::PathBuf;
use std::sync::Arc;

use serde_json::{Value, json};

use super::on_pool;
use super::state::{Ctx, Entry, R};
use crate::remote::devices::tab::RemoteTab;
use crate::server::Fault;

impl Entry {
    pub(super) fn remote_tab(&self) -> Option<Arc<RemoteTab>> {
        let id = (*self.remote_handle.as_ref()?.borrow())?;
        crate::remote::devices::tabs::entry_tab(id).ok()
    }

    pub(super) fn status_payload(&self) -> Option<Value> {
        if let Some(tab) = self.remote_tab() {
            return Some(tab.status_payload());
        }
        let mut status = self.local_status.clone()?;
        status["cwd"] = json!(self.cwd.as_ref()?);
        Some(status)
    }
}

/// Local lanes and attached peer tabs publish the whole payload. During attach, and for a
/// hosted view, ask the existing mirror for just this tab's facts and check its identity again.
pub(crate) async fn ipc_status(id: Option<u64>, win: i64) -> R<Value> {
    on_pool(id, move |ctx| {
        Box::pin(async move {
            let starting =
                |cwd: Option<String>| json!({"status":"starting","cwd":cwd.unwrap_or_default()});
            let Some(ctx) = ctx else {
                return Ok(starting(None));
            };
            let selected = ctx.with(|pool| {
                let entry = Ctx::entry_for_window(pool, win, None)?;
                Some((entry.seq, entry.tab_id.clone(), entry.status_payload()))
            });
            let Some((seq, tab, status)) = selected else {
                return Ok(starting(ctx.window_cwd(win)));
            };
            if let Some(status) = status {
                return Ok(status);
            }
            let facts = ctx
                .ask("facts", json!({"tabs":[tab],"includeStatus":true}))
                .await?;
            let status = ctx.with(|pool| {
                let entry =
                    Ctx::entry_for_window(pool, win, Some(&tab)).filter(|e| e.seq == seq)?;
                entry.status_payload().or_else(|| {
                    let row = &facts[&tab];
                    let mut status = row
                        .get("statusPayload")
                        .filter(|v| v.is_object())
                        .cloned()
                        .unwrap_or_else(|| json!({"status":entry.status}));
                    status["cwd"] = json!(
                        entry
                            .cwd
                            .as_deref()
                            .or_else(|| row["cwd"].as_str())
                            .unwrap_or_default()
                    );
                    Some(status)
                })
            });
            Ok(status.unwrap_or_else(|| starting(ctx.window_cwd(win))))
        })
    })
    .await?
}

pub(crate) struct ProjectTarget {
    pool: u64,
    win: i64,
    seq: u64,
    tab: String,
    pub device: Option<String>,
    pub cwd: String,
}

/// Read the selected cwd once for both the project sheet and session scoping on a peer.
/// An explicit file tab and a peer filter must match before any handle is consulted.
async fn target(
    id: Option<u64>,
    win: i64,
    tab: Option<String>,
    peer: Option<String>,
) -> R<Option<ProjectTarget>> {
    on_pool(id, move |ctx| {
        Box::pin(async move {
            let Some(ctx) = ctx else {
                return Ok(None);
            };
            let selected = ctx.with(|pool| {
                let e = Ctx::entry_for_window(pool, win, tab.as_deref())
                    .filter(|e| peer.is_none() || e.device == peer)?;
                let cwd = e.remote_tab().map(|t| t.cwd()).or_else(|| e.cwd.clone());
                Some((e.seq, e.tab_id.clone(), e.device.clone(), cwd))
            });
            let Some((seq, tab, device, cwd)) = selected else {
                return Ok(None);
            };
            let cwd = match cwd {
                Some(cwd) => cwd,
                None => {
                    let facts = ctx.facts(std::slice::from_ref(&tab)).await?;
                    let cwd = ctx.with(|pool| {
                        let e = Ctx::entry_for_window(pool, win, Some(&tab))
                            .filter(|e| e.seq == seq && e.device == device)?;
                        e.remote_tab()
                            .map(|t| t.cwd())
                            .or_else(|| e.cwd.clone())
                            .or_else(|| facts[&tab]["cwd"].as_str().map(str::to_owned))
                    });
                    let Some(cwd) = cwd else { return Ok(None) };
                    cwd
                }
            };
            Ok(Some(ProjectTarget {
                pool: ctx.out.id(),
                win,
                seq,
                tab,
                device,
                cwd,
            }))
        })
    })
    .await?
}

pub(crate) async fn file_peer_cwd(win: i64, device: String, tab: String) -> R<Option<String>> {
    Ok(target(None, win, Some(tab), Some(device))
        .await?
        .map(|t| t.cwd))
}

/// A local list or search uses the window's original folder when its selected
/// tab is still starting or runs on another computer.
pub(crate) async fn ipc_session_cwd(win: i64) -> R<Option<Value>> {
    if let Some(selected) = target(None, win, None, None).await?
        && selected.device.is_none()
    {
        return Ok(Some(Value::String(selected.cwd)));
    }
    on_pool(None, move |ctx| {
        Box::pin(async move { ctx.and_then(|ctx| ctx.window_cwd(win)).map(Value::String) })
    })
    .await
}

pub(crate) async fn ipc_peer_cwd(win: i64, device: String) -> R<Option<Value>> {
    Ok(target(None, win, None, Some(device))
        .await?
        .map(|t| Value::String(t.cwd)))
}

pub(crate) async fn ipc_project_target(id: Option<u64>, win: i64) -> R<Option<ProjectTarget>> {
    target(id, win, None, None).await
}

/// Only an existing session on the owning host can follow its folder into a bot.
pub(crate) async fn check_project_folder(cwd: &str, session: Option<&str>) -> R<()> {
    if let Some(reason) = super::windows::AcquireRefusal::for_bot(cwd, session).await {
        return Err(reason.fault());
    }
    Ok(())
}

impl ProjectTarget {
    /// A change of folder intentionally starts without a resume file. The mirror still owns
    /// the sequence and launch gates of restart(cwd), including the remote tab's link.
    pub(crate) async fn apply(self, profile: Option<PathBuf>, cwd: String) -> R<bool> {
        on_pool(Some(self.pool), move |ctx| {
            Box::pin(async move {
                let Some(ctx) = ctx else { return Ok(false) };
                let live = ctx.with(|pool| {
                    Ctx::entry_for_window(pool, self.win, Some(&self.tab))
                        .is_some_and(|e| e.seq == self.seq && e.device == self.device)
                });
                if !live {
                    return Ok(false);
                }
                if self.device.is_none() {
                    // Both project pickers must refuse before changing desktop defaults.
                    check_project_folder(&cwd, None).await?;
                    let path = profile
                        .ok_or_else(|| {
                            Fault::new("sidecar_unavailable", "No profile for this window")
                        })?
                        .join("prefs.json");
                    crate::prefs::update(&path.to_string_lossy(), "lastProject", |_| {
                        Some(json!(cwd))
                    })?;
                    if ctx.change_window_cwd(self.win, &cwd) {
                        ctx.push(&json!({"k":"desktopWindowCwd", "win":self.win, "cwd":cwd}));
                    }
                }
                ctx.ask("restart", json!({"tab":self.tab, "cwd":cwd}))
                    .await?;
                Ok(true)
            })
        })
        .await?
    }
}
