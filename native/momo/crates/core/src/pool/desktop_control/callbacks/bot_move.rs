//! A bot's folder moves with its name (`agentctl/service/work/bot_move.rs`). That side renames the folder and keeps the
//! registry; this one stops the omp of every chat there first (Windows refuses to rename a folder a process runs in),
//! moves the chats' files and starts the tabs again in the new folder. `agentctl::bot_folder` picks the tabs.
use super::{Ctx, R, pool, stored};
use crate::agentctl::bot_folder;
use crate::server::Fault;
use crate::sessions::ipc;
use serde_json::{Map, Value, json};
use std::collections::HashMap;

fn invalid(field: &str) -> Fault {
    Fault::invalid_params(format!("Expected {field}"))
}

pub(super) async fn dispatch(ctx: &Ctx, method: &str, args: &Value) -> R<Value> {
    let text = |name: &str| {
        args[name]
            .as_str()
            .filter(|value| !value.is_empty())
            .ok_or_else(|| invalid(name))
    };
    match method {
        "bots.release" => release(ctx, text("folder")?).await?,
        "bots.relocate" => return relocate(ctx, text("from")?, text("to")?, args).await,
        "bots.restoreSession" => {
            return Ok(json!(move_file(ctx, text("session")?, text("cwd")?).await?));
        }
        "bots.restartTabs" => {
            let folder = text("folder")?;
            for root in [text("from")?, text("to")?] {
                let query = json!({"folder":root,"rows":rows(ctx),"paths":args["paths"]});
                let tabs = bot_folder::plan("restart", query)?;
                for tab in tabs.as_array().into_iter().flatten() {
                    let id = tab["tabId"].as_str().unwrap_or_default();
                    restart_in(ctx, id, folder, tab["sessionPath"].as_str()).await?;
                }
            }
        }
        _ => return Err(super::unsupported(method)),
    }
    Ok(Value::Null)
}

/// This computer's tabs as the planner reads them.
fn rows(ctx: &Ctx) -> Vec<Value> {
    ctx.with(|pool| {
        pool.entries
            .iter()
            .filter(|e| !e.hosted_view)
            .map(|e| {
                json!({"tabId":e.tab_id,"cwd":e.cwd.as_deref().unwrap_or_default(),"device":e.device,
                    "backend":e.backend,"sessionPath":e.session_file,"facts":{"busy":e.busy()},
                    "compacting":e.tracking.run.compacting,"resuming":e.resuming,"status":e.status})
            })
            .collect()
    })
}

fn running(ctx: &Ctx, tab: &str) -> bool {
    ctx.with(|pool| {
        pool.entry(tab)
            .and_then(|entry| entry.page.lane.as_deref())
            .is_some_and(|lane| pool::page::stock_process(lane).is_some())
    })
}

/// The place of the next numbered command of `tab`'s lane, and the lane it goes to.
fn reserve(ctx: &Ctx, tab: &str) -> Option<(String, crate::sidecar::LocalLane, u64)> {
    ctx.with(|pool| {
        let entry = pool.entry(tab)?;
        let (id, lane) = entry.page.lane.clone().zip(entry.local_lane.clone())?;
        let next = pool.desktop.as_mut()?.next.get_mut(tab)?;
        let seq = *next;
        *next += 1;
        Some((id, lane, seq))
    })
}

fn next_of(ctx: &Ctx, tab: &str) -> Option<u64> {
    ctx.with(|pool| pool.desktop.as_ref()?.next.get(tab).copied())
}

/// Stops the omp of every chat in `folder` and answers once each has exited.
async fn release(ctx: &Ctx, folder: &str) -> R<()> {
    let ids: Vec<String> = serde_json::from_value(bot_folder::plan(
        "release",
        json!({"folder":folder,"rows":rows(ctx)}),
    )?)
    .map_err(Fault::internal)?;
    // The place each stopped lane is at. A chat that started again meanwhile took a later one.
    let mut stopped: HashMap<String, Option<u64>> = HashMap::new();
    for tab in ids.into_iter().filter(|tab| running(ctx, tab)) {
        let spawn = ctx.with(|pool| {
            let lane = pool.entry(&tab)?.page.lane.clone()?;
            Some(pool::page::stock_process(&lane)?.1)
        });
        let Some((id, lane, seq)) = reserve(ctx, &tab) else {
            continue;
        };
        if !lane.sleep_stock(&id, seq, spawn).await {
            continue;
        }
        let Some((id, lane, seq)) = reserve(ctx, &tab) else {
            continue;
        };
        if lane.when_exited(&id, seq).await {
            let place = next_of(ctx, &tab);
            stopped.insert(tab, place);
        }
    }
    let mut rows = rows(ctx);
    for row in &mut rows {
        let tab = row["tabId"].as_str().unwrap_or_default();
        let alive = match stopped.get(tab) {
            Some(place) => next_of(ctx, tab) != *place,
            None => running(ctx, tab),
        };
        row["alive"] = json!(alive);
    }
    bot_folder::plan("released", json!({"folder":folder,"rows":rows}))?;
    Ok(())
}

#[cfg(test)]
tokio::task_local! {
    /// Stock's move, in place of a session storage: a file and its new folder, answered with its path there.
    static MOVE: fn(&str, &str) -> R<String>;
}

async fn move_file(ctx: &Ctx, session: &str, cwd: &str) -> R<String> {
    #[cfg(test)]
    if let Ok(moved) = MOVE.try_with(|each| each(session, cwd)) {
        return moved;
    }
    ipc::move_bot_session(&stored::profile(ctx)?, session, cwd).await
}

async fn planned(session: &str, cwd: &str) -> R<String> {
    #[cfg(test)]
    if let Ok(moved) = MOVE.try_with(|each| each(session, cwd)) {
        return moved;
    }
    ipc::plan_bot_session_move(session, cwd).await
}

/// Moves each chat's file to the folder's new place and starts its tab again there. A preflight only answers where
/// each file would go. Runs again safely: a file an earlier pass already moved is found by its name and id.
async fn relocate(ctx: &Ctx, from: &str, to: &str, args: &Value) -> R<Value> {
    let preflight = args["preflight"] == true;
    let plan = bot_folder::plan(
        "relocate",
        json!({"folder":from,"rows":rows(ctx),"sessions":args["sessions"],"preflight":preflight}),
    )?;
    let texts = |key: &str| -> Vec<String> {
        plan[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|value| value.as_str().map(str::to_owned))
            .collect()
    };
    let mut moved = Map::new();
    let mut listed: Option<Value> = None;
    for session in texts("sessions") {
        let file = if preflight {
            planned(&session, to).await?
        } else {
            let mut lookup = json!({"sessionPath":session,"cwd":to});
            if bot_folder::relocated(lookup.clone()).await?["exists"] == true {
                move_file(ctx, &session, to).await?
            } else {
                if listed.is_none() {
                    listed = Some(identities(&stored::list(ctx, &Value::Null).await?));
                }
                lookup["stored"] = json!(listed);
                bot_folder::relocated(lookup).await?["path"]
                    .as_str()
                    .ok_or_else(|| invalid("the moved session"))?
                    .to_owned()
            }
        };
        moved.insert(session, json!(file));
    }
    if preflight {
        let targets: std::collections::HashSet<_> =
            moved.values().filter_map(Value::as_str).collect();
        if targets.len() != moved.len() {
            return Err(Fault::new(
                "bot_folder",
                "Two sessions share a destination.",
            ));
        }
        return Ok(Value::Object(moved));
    }
    for (session, file) in &moved {
        let owner = ctx.with(|pool| {
            pool.owner_entry(None, session)
                .map(|entry| entry.tab_id.clone())
        });
        if let Some(tab) = owner {
            restart_in(ctx, &tab, to, file.as_str()).await?;
        }
    }
    // A new chat there nobody wrote to yet holds no session: it starts again in the new folder.
    for tab in texts("unwritten") {
        restart_in(ctx, &tab, to, None).await?;
    }
    Ok(Value::Object(moved))
}

/// The catalog's rows with a file of their own: a native session has neither the path nor the folder looked for.
fn identities(rows: &Value) -> Value {
    rows.as_array()
        .into_iter()
        .flatten()
        .filter(|row| ["path", "id", "cwd"].iter().all(|key| row[key].is_string()))
        .map(|row| json!({"path":row["path"],"id":row["id"],"cwd":row["cwd"]}))
        .collect()
}

/// The tab names its new folder and file before its omp is up, so a message to the moved chat finds this tab.
async fn restart_in(ctx: &Ctx, tab: &str, cwd: &str, file: Option<&str>) -> R<()> {
    let Some(win) = ctx.with(|pool| {
        let entry = pool.entry_mut(tab)?;
        entry.cwd = Some(cwd.to_owned());
        Some(entry.win_id)
    }) else {
        return Ok(());
    };
    if let Some(file) = file {
        ctx.register_session_file(tab, file).await?;
    }
    let bound = ctx.with(|pool| {
        let entry = pool.entry(tab)?;
        entry.page.lane.clone().zip(entry.local_lane.clone())
    });
    if let Some((id, lane)) = bound {
        let seq = ctx
            .ask("restart", json!({"tab":tab,"lane":id}))
            .await?
            .as_u64()
            .ok_or_else(super::gone)?;
        lane.restart_in(&id, seq, Some(cwd.to_owned()), file.map(str::to_owned));
    }
    ctx.forward_status(tab).await?;
    ctx.notify_window_tabs_changed(win).await
}

#[cfg(test)]
mod tests {
    use super::super::dispatch as callback;
    use super::*;
    use crate::pool::desktop_resume::test_desktop;

    const FROM: &str = "/bots/ada";
    const TO: &str = "/bots/grace";

    fn stock(session: &str, cwd: &str) -> R<String> {
        let name = std::path::Path::new(session).file_name().unwrap();
        Ok(format!("{cwd}/{}", name.to_str().unwrap()))
    }

    /// `held` is the bot's open chat on `file`, over a lane that records its lifecycle.
    async fn chat(
        ctx: &Ctx,
        lane: &str,
        file: Option<&str>,
    ) -> tokio::sync::mpsc::UnboundedReceiver<Value> {
        let seen = crate::sidecar::register_test_command_lane_with_state(
            lane,
            Some(json!({"lifecycle":true})),
        );
        ctx.name_lane("held", Some(lane.into()));
        ctx.with(|p| {
            p.desktop.as_mut().unwrap().next.insert("held".into(), 1);
            let entry = p.entry_mut("held").unwrap();
            entry.cwd = Some(FROM.into());
            entry.local_lane = crate::sidecar::local_lane(lane);
        });
        if let Some(file) = file {
            ctx.register_session_file("held", file).await.unwrap();
        }
        seen
    }

    fn end(ctx: &Ctx, lane: &str) {
        ctx.name_lane("held", None);
        crate::sidecar::unregister_test_lane(lane);
    }

    #[tokio::test]
    async fn a_renamed_bots_open_chat_moves_with_its_folder_and_starts_again_there() {
        let (dir, ctx) = test_desktop();
        let file = dir.path().join("time_id.jsonl");
        std::fs::write(&file, "").unwrap();
        let file = file.to_str().unwrap();
        let lane = "bot-move-chat";
        let mut seen = chat(&ctx, lane, Some(file)).await;
        let args = |preflight| json!({"from":FROM,"to":TO,"sessions":[file],"preflight":preflight});
        let target = format!("{TO}/time_id.jsonl");

        let planned = MOVE
            .scope(stock, callback(&ctx, "bots.relocate", &args(true)))
            .await
            .unwrap();
        assert_eq!(planned, json!({file:target}));
        assert!(seen.try_recv().is_err());
        assert_eq!(
            ctx.with(|p| p.entry("held").unwrap().cwd.clone())
                .as_deref(),
            Some(FROM)
        );

        let moved = MOVE
            .scope(stock, callback(&ctx, "bots.relocate", &args(false)))
            .await
            .unwrap();
        assert_eq!(moved, planned);
        assert_eq!(
            seen.recv().await.unwrap(),
            json!({"lifecycle":"restart","cwd":TO,"session":target})
        );
        ctx.with(|p| {
            let entry = p.owner_entry(None, &target).unwrap();
            assert_eq!(
                (entry.tab_id.as_str(), entry.cwd.as_deref()),
                ("held", Some(TO))
            );
            assert_eq!(entry.status, "starting");
            assert!(p.owner_entry(None, file).is_none());
        });
        end(&ctx, lane);
    }

    #[tokio::test]
    async fn a_folder_is_released_only_once_its_chats_have_stopped() {
        let (_dir, ctx) = test_desktop();
        let lane = "bot-move-release";
        let mut seen = chat(&ctx, lane, Some("/s/time_id.jsonl")).await;
        let args = json!({"folder":FROM});
        // Nothing runs: there is nothing to stop.
        callback(&ctx, "bots.release", &args).await.unwrap();
        assert!(seen.try_recv().is_err());

        pool::page::test_stock_process(lane, 41, 7);
        callback(&ctx, "bots.release", &args).await.unwrap();
        assert_eq!(
            seen.try_recv().unwrap(),
            json!({"lifecycle":"sleep","spawn":7})
        );
        assert_eq!(seen.try_recv().unwrap(), json!({"lifecycle":"exited"}));

        ctx.with(|p| p.entry_mut("held").unwrap().tracking.run.running = true);
        let busy = callback(&ctx, "bots.release", &args).await.unwrap_err();
        assert!(busy.message.contains("still uses"), "{}", busy.message);
        assert!(seen.try_recv().is_err());
        end(&ctx, lane);
    }

    #[tokio::test]
    async fn a_cancelled_move_puts_the_chats_back_in_the_kept_folder() {
        let (_dir, ctx) = test_desktop();
        let lane = "bot-move-back";
        let mut seen = chat(&ctx, lane, Some("/s/new.jsonl")).await;
        ctx.with(|p| p.entry_mut("held").unwrap().cwd = Some(TO.into()));
        let restored = MOVE
            .scope(
                stock,
                callback(
                    &ctx,
                    "bots.restoreSession",
                    &json!({"session":"/s/new.jsonl","cwd":FROM}),
                ),
            )
            .await
            .unwrap();
        assert_eq!(restored, format!("{FROM}/new.jsonl"));
        let args = json!({"from":FROM,"to":TO,"folder":FROM,"paths":{"/s/new.jsonl":restored}});
        callback(&ctx, "bots.restartTabs", &args).await.unwrap();
        assert_eq!(
            seen.recv().await.unwrap(),
            json!({"lifecycle":"restart","cwd":FROM,"session":restored})
        );
        end(&ctx, lane);
    }
}
