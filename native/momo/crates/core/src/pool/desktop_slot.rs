//! Apply the slot policy on the pool thread. A grant, revoke or restart is always
//! pinned to the local inbox and spawn that emitted the original acquisition.
use super::{
    no_desktop, spawn,
    state::{Ctx, R},
};
use crate::{
    hub::desktop_slot::{Op, Slot},
    sidecar::{DesktopProcessAction as Action, LocalLane},
};
use serde_json::{Value, json};
use std::{collections::HashMap, time::Duration};

#[derive(Clone)]
struct Owner {
    tab: String,
    lane: LocalLane,
    spawn: u64,
    confirmed: tokio::sync::watch::Receiver<bool>,
}
pub(super) struct Host {
    policy: Slot,
    owners: HashMap<String, Owner>,
    state: Value,
    deadline: Option<u64>,
}
impl Host {
    pub(super) fn new() -> Self {
        Self {
            policy: Slot::desktop(),
            owners: HashMap::new(),
            state: Value::Null,
            deadline: None,
        }
    }
}
fn step(ctx: &Ctx, op: Op) -> R<Value> {
    let (data, owners, arm) = ctx.with(|pool| {
        let slot = &mut pool.desktop.as_mut().ok_or_else(no_desktop)?.slot;
        let data = slot.policy.apply_desktop(op)?;
        let deadline = data["deadline"].as_u64();
        let arm = (deadline != slot.deadline).then_some(deadline).flatten();
        slot.deadline = deadline;
        slot.state = data.clone();
        Ok::<_, crate::server::Fault>((data, slot.owners.clone(), arm))
    })?;
    if let Some(deadline) = arm {
        let ctx = ctx.clone();
        spawn(async move {
            crate::clock::sleep(Duration::from_millis(
                deadline.saturating_sub(momo_base::clock::now_ms()),
            ))
            .await;
            if ctx.with(|p| p.desktop.as_ref().and_then(|d| d.slot.deadline) == Some(deadline)) {
                let _ = step(&ctx, Op::Tick);
            }
        });
    }
    for effect in data["effects"].as_array().into_iter().flatten() {
        let Some(owner) = effect["tabId"]
            .as_str()
            .and_then(|key| owners.get(key))
            .cloned()
        else {
            continue;
        };
        let effect = effect.clone();
        let ctx = ctx.clone();
        spawn(async move {
            let ok = owner.lane.desktop_effect(owner.spawn, &effect).await;
            if let (Some(lease), Some(attempt)) =
                (effect["lease"].as_u64(), effect["attempt"].as_u64())
            {
                let _ = step(&ctx, Op::Answered { lease, attempt, ok });
            }
        });
    }
    let view = |id: &Value| {
        let owner = owners.get(id.as_str()?)?;
        let title = ctx
            .with(|pool| {
                pool.entry(&owner.tab)
                    .and_then(|e| e.title.clone().flatten().or_else(|| e.cwd.clone()))
            })
            .unwrap_or_else(|| owner.tab.clone());
        Some(json!({"tabId":owner.tab,"title":title}))
    };
    let holder = view(&data["holder"]["tabId"]).map(|mut row| {
        row["since"] = data["holder"]["since"].clone();
        if data["holder"]["failed"] == true {
            row["revokeFailed"] = json!(true);
        }
        row
    });
    let queue = data["queue"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(view)
        .collect::<Vec<_>>();
    let state = json!({"holder":holder,"queue":queue});
    if data["changed"] == true {
        let tabs = ctx.with(|pool| {
            pool.entries
                .iter()
                .filter(|e| e.device.is_none())
                .map(|e| e.tab_id.clone())
                .collect::<Vec<_>>()
        });
        for tab in tabs {
            let _ = ctx.page_batch(
                &tab,
                vec![json!({"type":"desktop_slot_update","state":state})],
                None,
            );
        }
    }
    Ok(state)
}

pub(super) fn frame(ctx: &Ctx, tab: &str, lane: &str, id: u64, frame: &Value) {
    if !matches!(frame["processId"].as_u64(), Some(1..=2_147_483_647)) {
        return;
    }
    let key = format!("{lane}:{id}");
    let op = match frame["type"].as_str() {
        Some("desktop_slot_acquire") if frame["requestId"].is_string() => Op::Acquire {
            tab_id: key.clone(),
            request_id: frame["requestId"].as_str().unwrap_or_default().into(),
        },
        Some("desktop_slot_touch") => Op::Touch {
            tab_id: key.clone(),
        },
        Some("desktop_slot_release") => Op::Release {
            tab_id: key.clone(),
        },
        _ => return,
    };
    let Some(watch) = ctx.with(|p| {
        let entry = p.entry(tab)?;
        if entry.device.is_some() || entry.page.lane.as_deref() != Some(lane) {
            return None;
        }
        let local = entry.local_lane.clone()?;
        let owners = &mut p.desktop.as_mut()?.slot.owners;
        if owners.contains_key(&key) {
            return Some(None);
        }
        if !matches!(op, Op::Acquire { .. }) {
            return None;
        }
        let (exit, confirmed) = tokio::sync::watch::channel(false);
        owners.insert(
            key.clone(),
            Owner {
                tab: tab.into(),
                lane: local.clone(),
                spawn: id,
                confirmed,
            },
        );
        Some(Some((local, exit)))
    }) else {
        return;
    };
    if let Some((local, exit)) = watch {
        let ctx = ctx.clone();
        spawn(async move {
            if local.desktop_process(id, Action::Watch).await {
                exit.send_replace(true);
                let _ = step(
                    &ctx,
                    Op::Crashed {
                        tab_id: key.clone(),
                    },
                );
                ctx.with(|p| {
                    if let Some(d) = &mut p.desktop {
                        d.slot.owners.remove(&key);
                    }
                });
            }
        });
    }
    let _ = step(ctx, op);
}

pub(super) fn closed(ctx: &Ctx, lane: &str) {
    let keys = ctx.with(|p| {
        p.desktop
            .as_ref()
            .into_iter()
            .flat_map(|d| d.slot.owners.iter())
            .filter(|(key, owner)| **key == format!("{lane}:{}", owner.spawn))
            .map(|(key, _)| key.clone())
            .collect::<Vec<_>>()
    });
    for tab_id in keys {
        let _ = step(ctx, Op::Closed { tab_id });
    }
}

pub(super) async fn command(ctx: &Ctx, c: &Value) -> R<Value> {
    let current = ctx.with(|p| {
        let slot = &p.desktop.as_ref()?.slot;
        let holder = &slot.state["holder"];
        let key = holder["tabId"].as_str()?;
        Some((
            key.to_owned(),
            slot.owners.get(key)?.clone(),
            holder["failed"] == true,
            holder["lease"].as_u64()?,
        ))
    });
    let mut op = Op::Tick;
    match c["type"].as_str() {
        Some("desktop_slot_retry") => op = Op::Retry,
        Some("desktop_slot_stop") => {
            if let Some((tab_id, owner, _, _)) = current {
                owner.lane.desktop_process(owner.spawn, Action::Abort).await;
                op = Op::Stop { tab_id };
            }
        }
        Some("desktop_slot_kill") => {
            let gone = if let Some((_, mut owner, true, lease)) = current {
                let stopped = owner
                    .lane
                    .desktop_process(owner.spawn, Action::Restart)
                    .await;
                op = Op::Killed { lease };
                stopped
                    && matches!(
                        tokio::time::timeout(
                            Duration::from_secs(5),
                            owner.confirmed.wait_for(|gone| *gone),
                        )
                        .await,
                        Ok(Ok(_))
                    )
            } else {
                false
            };
            if !gone {
                return Ok(
                    json!({"id":c["id"],"type":"response","command":c["type"],"success":false,"error":"The session has not exited. The screen stays reserved for it."}),
                );
            }
        }
        _ => {}
    }
    Ok(
        json!({"id":c["id"],"type":"response","command":c["type"],"success":true,"data":step(ctx,op)?}),
    )
}
