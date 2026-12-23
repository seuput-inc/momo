//! Session mutations consult the desktop owner across windows. Releasing a tab
//! removes it from the owner map before its process has necessarily stopped.
use std::cell::RefCell;
use std::collections::HashMap;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::watch;

use super::state::{Ctx, Entry, R, owner_key};
use crate::agentctl::service::host::canonical_local_path_key;
use crate::server::Fault;

struct Exit {
    folder: Option<String>,
    receipt: watch::Receiver<Option<bool>>,
}

type Exits = HashMap<(u64, String, u64), Exit>;

thread_local! {
    static EXITING: RefCell<Exits> = RefCell::new(HashMap::new());
    static TURN_CHANGE: watch::Sender<()> = watch::channel(()).0;
}

fn key(path: &str, device: Option<&str>) -> String {
    if device.is_none() && path.ends_with(".jsonl") {
        canonical_local_path_key(path)
    } else {
        owner_key(device, path)
    }
}

/// Registered while the entry is still locked, including a close the renderer
/// requested before issuing its delete. A missed receipt must fail closed.
pub(super) fn retiring(pool: u64, entry: &Entry) {
    // Closed while it goes on in another session: its process can still write to either one.
    let next = entry
        .session_change
        .as_ref()
        .and_then(|c| c.target.as_ref());
    for path in entry.session_file.iter().chain(next) {
        retire(pool, entry, path);
    }
}

fn retire(pool: u64, entry: &Entry, path: &str) {
    let (Some(id), Some(lane)) = (&entry.page.lane, &entry.local_lane) else {
        return;
    };
    let tag = (pool, key(path, entry.device.as_deref()), entry.seq);
    let (sender, receiver) = watch::channel(None);
    let folder = entry
        .worktree
        .as_ref()
        .and_then(|tree| tree["path"].as_str())
        .or(entry.cwd.as_deref())
        .map(canonical_local_path_key);
    EXITING.with_borrow_mut(|exits| {
        exits.insert(
            tag.clone(),
            Exit {
                folder,
                receipt: receiver,
            },
        )
    });
    let lane = lane.clone();
    let id = id.clone();
    super::spawn(async move {
        let gone = lane.exit_confirmed(&id).await;
        sender.send_replace(Some(gone));
        if gone {
            EXITING.with_borrow_mut(|exits| exits.remove(&tag));
        }
    });
}

/// Orphans have no session id to wait on. A missing exit receipt must
/// also stop the background pass, even after the tab left the pool.
pub(super) fn pending_exit_in(pool: u64, path: &str) -> bool {
    EXITING.with_borrow(|exits| {
        exits.iter().any(|((id, _, _), exit)| {
            *id == pool
                && exit
                    .folder
                    .as_ref()
                    .is_none_or(|cwd| crate::disk::cleanup_holds(path, cwd))
        })
    })
}

pub(super) async fn exited(pool: u64, path: &str, device: Option<&str>) -> R<()> {
    let key = key(path, device);
    let pending = EXITING.with_borrow(|exits| {
        exits
            .iter()
            .filter(|((id, file, _), _)| *id == pool && file == &key)
            .map(|(_, exit)| exit.receipt.clone())
            .collect::<Vec<_>>()
    });
    for mut rx in pending {
        if !matches!(
            rx.wait_for(Option::is_some).await.as_deref(),
            Ok(Some(true))
        ) {
            return Err(running());
        }
    }
    Ok(())
}

fn running() -> Fault {
    Fault::new("session_running", "Session is currently running")
}

pub(super) fn turn_changed() {
    TURN_CHANGE.with(|tx| {
        tx.send_replace(());
    });
}

async fn stop(ctx: &Ctx, path: &str) -> R<()> {
    let Some(tab) = ctx.with(|pool| pool.owner_entry(None, path).map(|e| e.tab_id.clone())) else {
        return Ok(());
    };
    stop_tab(ctx, &tab).await
}

pub(super) async fn stop_tab(ctx: &Ctx, tab: &str) -> R<()> {
    let Some((seq, lane, millis)) = ctx.with(|pool| {
        let owner = pool.entry(tab).filter(|e| e.busy())?;
        Some((owner.seq, owner.local_lane.clone(), pool.stop_wait_ms))
    }) else {
        return Ok(());
    };
    let mut change = TURN_CHANGE.with(watch::Sender::subscribe);
    ctx.signal_stop(tab, lane).await?;
    tokio::time::timeout(Duration::from_millis(millis), async {
        while !ctx.with(|pool| super::routes::stop_settled(pool, tab, seq)) {
            if change.changed().await.is_err() {
                return Err(running());
            }
        }
        Ok(())
    })
    .await
    .map_err(|_| {
        Fault::new(
            "session_running",
            "The session's turn did not end after Stop",
        )
    })?
}

async fn rename(ctx: &Ctx, path: &str, name: &str, owner: Option<&str>) -> R<()> {
    let starting = || Fault::new("session_starting", "Session is still starting");
    if owner.is_some() || ctx.session_owner_is_live(path, None).await? {
        let tab = match owner {
            Some(tab) => tab.to_owned(),
            None => ctx.ready_owner(path, None).ok_or_else(starting)?,
        };
        let lane = ctx
            .with(|pool| {
                pool.entry(&tab)
                    .filter(|entry| entry.status == "ready")
                    .and_then(|entry| entry.local_lane.clone())
            })
            .ok_or_else(starting)?;
        return lane.rename_session(path, name).await;
    }
    let native = !path.ends_with(".jsonl");
    if !native {
        crate::omp::rename_stored_session(path, name).await?;
    }
    if let Some(tab) = ctx.session_owner(path, None)["tabId"].as_str() {
        ctx.note_session_name(tab, name).await?;
    } else if native {
        return Err(Fault::new(
            "session_not_open",
            "A session of another agent is renamed in the tab that runs it",
        ));
    }
    Ok(())
}

pub(super) fn inspect(ctx: &Ctx, path: &str, device: Option<&str>) -> Value {
    ctx.with(|pool| {
        let Some(entry) = pool.owner_entry(device,path) else {return Value::Null};
        json!({"tabId":entry.tab_id,"seq":entry.seq,"busy":entry.switching_backend || entry.reject_close_busy(),
            "backend":entry.backend,"resumeHandle":entry.resume_handle})
    })
}

async fn close(ctx: &Ctx, path: &str, device: Option<&str>, expected: &Value) -> R<()> {
    let now = inspect(ctx, path, device);
    if !now.is_null() && (&now != expected || now["busy"] == true) {
        return Err(running());
    }
    let matched = ctx.close_owner(path, device).await?.ok_or_else(running)?;
    if ctx.with(|pool| pool.desktop.is_none()) {
        ctx.out
            .ask_later("exiting", &json!({"key":matched}))
            .await?;
        if device.is_none() && path.ends_with(".jsonl") {
            for alias in [path, &canonical_local_path_key(path)] {
                if alias != matched {
                    ctx.out.ask_later("exiting", &json!({"key":alias})).await?;
                }
            }
        }
    }
    exited(ctx.out.id(), path, device).await
}

pub(crate) async fn session_action(win: Option<i64>, action: Value) -> R<Value> {
    super::on_pool(None, move |ctx| {
        Box::pin(async move {
            let ctx =
                ctx.ok_or_else(|| Fault::new("no_instance", "The desktop pool is not open"))?;
            let bad = || Fault::new("invalid_params", "Invalid session action");
            let path = action["sessionPath"].as_str().ok_or_else(bad)?;
            let device = action["device"].as_str();
            match action["action"].as_str() {
                Some("handoffWindow") => {
                    win.ok_or_else(|| {
                        Fault::new("no_window", "No window to show the handed-over session")
                    })?;
                }
                Some("inspect") => return Ok(inspect(&ctx, path, device)),
                Some("close") => close(&ctx, path, device, &action["expected"]).await?,
                Some("stop") => stop(&ctx, path).await?,
                Some("rename") => {
                    rename(
                        &ctx,
                        path,
                        action["name"].as_str().ok_or_else(bad)?,
                        action["owner"].as_str(),
                    )
                    .await?
                }
                _ => return Err(bad()),
            }
            Ok(Value::Null)
        })
    })
    .await?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_detached_window_still_holds_its_file_until_exit_is_confirmed() {
        let pool = 412;
        let path = "lane-exit.jsonl";
        let key = (pool, key(path, None), 1);
        let (sender, receiver) = watch::channel(None);
        EXITING.with_borrow_mut(|exits| {
            exits.insert(
                key.clone(),
                Exit {
                    folder: Some("/repo/worker/src".into()),
                    receipt: receiver,
                },
            )
        });
        assert!(pending_exit_in(pool, "/repo/worker"));
        assert!(!pending_exit_in(pool, "/repo/other"));
        let wait = exited(pool, path, None);
        tokio::pin!(wait);
        assert!(futures_util::poll!(&mut wait).is_pending());
        exited(pool, path, Some("peer")).await.unwrap();
        exited(pool + 1, path, None).await.unwrap();
        sender.send_replace(Some(true));
        wait.await.unwrap();
        sender.send_replace(Some(false));
        assert_eq!(
            exited(pool, path, None).await.unwrap_err().code,
            "session_running"
        );
        EXITING.with_borrow_mut(|exits| exits.remove(&key));
    }
}
