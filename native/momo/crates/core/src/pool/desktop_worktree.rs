//! A session worktree starts through the new tab's own stock bridge. Restoring a
//! layout, switching a backend or receiving a page's binding never grants ownership.
use super::{Ctx, desktop_launch};
use crate::server::{Call, Fault, Scope};
use serde_json::{Value, json};
use std::time::Duration;

pub(super) fn candidate(item: &Value, backend: &Value) -> bool {
    item["fresh"] == true
        && item["kind"] == "agent"
        && item["win"].as_i64().is_some_and(|win| win > 0)
        && (backend.is_null() || backend["kind"] == "omp")
        && [
            "device",
            "sessionPath",
            "resumeHandle",
            "worktree",
            "botChat",
            "initialHistory",
            "lane",
        ]
        .iter()
        .all(|key| item[*key].is_null())
        && ["placeholder", "deferStart", "restorePending", "agentOpened"]
            .iter()
            .all(|key| item[*key] != true)
}

pub(super) fn begin(ctx: &Ctx, tab: &str, id: &str, ask: u64) {
    let Some((win, seq, cwd, lane)) = ctx.with(|pool| {
        let e = pool
            .entry(tab)
            .filter(|e| e.page.lane.as_deref() == Some(id))?;
        Some((e.win_id, e.seq, e.cwd.clone()?, e.local_lane.clone()?))
    }) else {
        return;
    };
    let (ctx, tab) = (ctx.clone(), tab.to_owned());
    super::spawn(async move {
        let current = || {
            ctx.with(|p| {
                !p.quitting
                    && p.entry(&tab).is_some_and(|e| {
                        e.seq == seq
                            && e.status == "starting"
                            && e.local_lane.as_ref().is_some_and(|l| l.same_lane(&lane))
                    })
            })
        };
        let start = async {
            let Ok(Some(raw)) = lane
                .bridge(
                    "worktree_lifecycle_settings",
                    &json!({}),
                    Duration::from_secs(3),
                )
                .await
            else {
                return Ok(None);
            };
            let settings: Value = serde_json::from_str(raw.get()).map_err(Fault::internal)?;
            if !current()
                || settings["eligible"] != true
                || !matches!(settings["onExit"].as_str(), Some("keep" | "remove" | "ask"))
            {
                return Ok(None);
            }
            match settings["onStart"].as_str() {
                Some("ask") => {
                    if desktop_launch::probe(
                        "worktree.promptAsk",
                        json!({"win":win,"tab":tab,"prompt":{"kind":"start","cwd":cwd}}),
                    )
                    .await?
                        != true
                        || !current()
                    {
                        return Ok(None);
                    }
                }
                Some("create") => {}
                _ => return Ok(None),
            }
            let mut params = json!({});
            if let Some(file) = ctx.with(|p| {
                p.desktop.as_ref()?.inputs["prefs"]
                    .as_str()
                    .map(str::to_owned)
            }) && let Some(prefix) = crate::prefs::get(&file, "worktreeBranchPrefix")?
                && let Some(prefix) = prefix.as_str().map(str::trim).filter(|s| !s.is_empty())
            {
                params["branchPrefix"] = json!(prefix);
            }
            let _lock = crate::pool::checkout::lock(&cwd).await;
            if !current() {
                return Ok(None);
            }
            let raw = lane
                .bridge(
                    "worktree_lifecycle_create",
                    &params,
                    Duration::from_secs(120),
                )
                .await?
                .ok_or_else(|| Fault::internal("Missing worktree binding"))?;
            let mut tree: Value = serde_json::from_str(raw.get()).map_err(Fault::internal)?;
            if tree["sourceCwd"] != cwd
                || !["path", "branch", "root", "baseCommit"]
                    .iter()
                    .all(|key| tree[*key].as_str().is_some_and(|s| !s.is_empty()))
            {
                return Err(Fault::internal("Invalid worktree binding"));
            }
            if !current() {
                return Ok(None);
            }
            let path = tree["path"].as_str().unwrap().to_owned();
            tree["name"] = tree["branch"].clone();
            tree["baseCwd"] = json!(cwd);
            tree["lifecycle"] = json!(true);
            tree["onExit"] = settings["onExit"].clone();
            ctx.with(|p| p.entry_mut(&tab).unwrap().cwd = Some(path.clone()));
            ctx.bind_worktree(&tab, tree, true).await?;
            Ok(Some(path))
        };
        let target = start.await.unwrap_or_else(|error| {
            if current() {
                crate::pages::send(
                    &[win],
                    "worktree-lifecycle:notice",
                    &json!({"kind":"create-failed","cwd":cwd,"message":error.message}),
                );
            }
            None
        });
        lane.finish_worktree_gate(ask, target);
    });
}

/// `scope`: cancelled, nothing of the tab or its worktree is touched any more, and an open question is withdrawn.
pub(super) async fn close(ctx: &Ctx, tab: &str, win: i64, seq: u64, scope: Scope) {
    let Some((events, tree)) = ctx.with(|p| {
        Some((
            p.desktop.as_ref()?.events.clone(),
            super::owned_tree(p.entry(tab)?)?.clone(),
        ))
    }) else {
        return;
    };
    let call = Call {
        events,
        scope,
        bin: None,
        params: serde_json::value::to_raw_value(&Value::Null).unwrap(),
    };
    if let Err(error) = super::finalize_tree(&call, ctx, tab, win, seq, &tree).await
        && !call.scope.cancelled()
    {
        crate::pages::send(
            &[win],
            "worktree-lifecycle:notice",
            &json!({"kind":"remove-failed","path":tree["path"],"message":error.message}),
        );
    }
}

#[test]
fn only_a_new_local_stock_session_can_ask_for_a_worktree() {
    let fresh = json!({"win":1,"kind":"agent","fresh":true});
    let omp = json!({"kind":"omp"});
    assert!(candidate(&fresh, &omp));
    assert!(!candidate(&fresh, &json!({"kind":"provider_cli"})));
    for (key, value) in [
        ("win", json!(-1)),
        ("kind", json!("chat")),
        ("agentOpened", json!(true)),
        ("placeholder", json!(true)),
        ("device", json!("peer")),
        ("fresh", json!(false)),
        ("sessionPath", json!("saved")),
        ("worktree", json!({})),
        ("deferStart", json!(true)),
        ("botChat", json!({})),
    ] {
        let mut item = fresh.clone();
        item[key] = value;
        assert!(!candidate(&item, &omp), "{key}");
    }
}
