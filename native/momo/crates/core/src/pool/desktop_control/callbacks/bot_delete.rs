//! The owner has confirmed AgentControl's plan. Resolve the current holder again
//! before touching a process, and let the ordinary session service own file deletion.
use super::{Ctx, DESKTOP, R, pool, stored};
use crate::agentctl::{bot_folder, service::sessions::worktrees::path_key};
use crate::server::Fault;
use crate::sessions::ipc;
use serde_json::{Value, json};

fn changed() -> Fault {
    Fault::new(
        "unverified_session",
        "The chat changed. Refresh its deletion preview.",
    )
}

pub(super) async fn dispatch(ctx: &Ctx, method: &str, args: &Value) -> R<Value> {
    let session = || {
        args["session"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(changed)
    };
    match method {
        "bots.folderIdle" => {
            let folder = args["folder"].as_str().ok_or_else(changed)?;
            let occupied = ctx.with(|pool| {
                pool.entries.iter().any(|entry| {
                    entry.device.is_none()
                        && !entry.hosted_view
                        && entry
                            .cwd
                            .as_deref()
                            .is_some_and(|cwd| bot_folder::inside(cwd, folder))
                })
            });
            if occupied {
                return Err(Fault::new(
                    "bot_folder",
                    "A chat still uses the bot folder.",
                ));
            }
        }
        // Paired computers' own tabs live in this pool under HOST. A viewer
        // of an ordinary window's session must never create a second row.
        "bots.hostedTabs" => {
            return Ok(ctx.with(|p| {
                Value::Array(
                    p.entries
                        .iter()
                        .filter(|e| {
                            e.win_id == pool::peer::HOST && e.device.is_none() && !e.hosted_view
                        })
                        .filter_map(|e| Some(json!([e.tab_id, e.cwd.as_ref()?, e.session_file])))
                        .collect(),
                )
            }));
        }
        "bots.closeHosted" => close_unsaved(ctx, session()?, true).await?,
        "bots.closeNative" => {
            let id = session()?;
            let matches = || {
                ctx.with(|pool| {
                    pool.owner_entry(None, id).is_none_or(|e| {
                        e.backend.is_some()
                            && json!(e.backend) == args["backend"]
                            && !e.switching_backend
                    })
                })
            };
            if !matches() {
                return Err(changed());
            }
            ipc::ipc_sessions_stop(stored::profile(ctx)?, vec![json!({"sessionPath":id})]).await?;
            if !matches() || ctx.close_owner(id, None).await?.is_none() {
                return Err(changed());
            }
            // AgentControl deletes the journal and records the backend-specific tombstone.
            pool::windows_lifecycle::exited(DESKTOP, id, None).await?;
        }
        "bots.cleanupSession" => {
            cleanup(
                ctx,
                session()?,
                args["device"].as_str(),
                args["release"] == true,
            )
            .await?
        }
        "bots.forgetProject" => {
            forget_project(ctx, args["folder"].as_str().ok_or_else(changed)?).await?
        }
        _ => return Err(super::unsupported(method)),
    }
    Ok(Value::Null)
}

async fn close_unsaved(ctx: &Ctx, tab: &str, hosted: bool) -> R<()> {
    let Some((win, seq, lane)) = ctx.with(|p| {
        let e = p.entry(tab)?;
        Some((
            e.win_id,
            e.seq,
            e.page.lane.clone().zip(e.local_lane.clone()),
        ))
    }) else {
        return Ok(());
    };
    let current = || {
        ctx.with(|p| {
            p.entry(tab).is_some_and(|e| {
                e.seq == seq
                    && e.device.is_none()
                    && !e.hosted_view
                    && e.session_file.is_none()
                    && (!hosted || e.win_id == pool::peer::HOST)
            })
        })
    };
    if !current() {
        return Err(changed());
    }
    pool::windows_lifecycle::stop_tab(ctx, tab).await?;
    // A first journal may have arrived during Stop. ipc_close_tab also checks
    // this guard immediately before removal, after the worktree policy read.
    if !current()
        || pool::ipc_close_tab(
            Some(DESKTOP),
            win,
            tab.into(),
            None,
            None,
            true,
            pool::Only::Unsaved,
        )
        .await?
            != pool::TabClose::Released
    {
        return Err(changed());
    }
    ctx.send_tab_list(win, Some(&[tab.to_owned()]), None)
        .await?;
    if let Some((id, lane)) = lane
        && !lane.exit_confirmed(&id).await
    {
        return Err(changed());
    }
    Ok(())
}

fn plan(ctx: &Ctx, session: &str, device: Option<&str>, release: bool, closed: &Value) -> R<Value> {
    let host = crate::hub::desktop::bots::control_devices()
        .into_iter()
        .find(|d| d["id"].as_str() == device)
        .unwrap_or_default();
    let mut tabs = ctx.with(|pool| {
        pool.entries
            .iter()
            .filter(|e| !e.hosted_view && e.device.as_deref() == device)
            .map(|e| {
                let handle = e.resume_handle.as_ref().filter(|h| {
                    Some(h.backend) == e.backend && h.native_id == session
                });
                json!({"tabId":e.tab_id, "device":e.device, "sessionPath":e.session_file, "nativeHandle":handle})
            })
            .collect::<Vec<_>>()
    });
    if release {
        for tab in &mut tabs {
            tab["formerIds"] =
                json!(ctx.former_tab_ids(tab["tabId"].as_str().ok_or_else(changed)?));
        }
    }
    let request = json!({"session":session,"device":device,"release":release,"closed":closed,"tabs":tabs,
        "online":device.is_none() || host["state"] == "online","deviceName":host["name"]});
    bot_folder::cleanup(&serde_json::value::to_raw_value(&request).map_err(Fault::internal)?)
}

async fn cleanup(ctx: &Ctx, session: &str, device: Option<&str>, release: bool) -> R<()> {
    let mut closed = if release {
        let saved = crate::prefs::get(&stored::prefs(ctx)?, stored::CLOSED)?;
        json!(stored::children(saved.as_ref()))
    } else {
        json!([])
    };
    let action = plan(ctx, session, device, release, &closed)?;
    match action["kind"].as_str() {
        Some("none") => Ok(()),
        Some("unsaved") => close_unsaved(ctx, session, false).await,
        Some("release") => {
            // A handed-in session keeps its process and file. Only its link
            // to the bot disappears, including any closed family entry.
            let remove = action["remove"].as_array().ok_or_else(changed)?;
            if !remove.is_empty() {
                let rows = closed.as_array_mut().ok_or_else(changed)?;
                for index in remove.iter().rev() {
                    rows.remove(index.as_u64().ok_or_else(changed)? as usize);
                }
                stored::record(ctx, &json!({"rows":rows}))?;
            }
            for tab in action["tabIds"].as_array().ok_or_else(changed)? {
                ctx.set_tab_opener(tab.as_str().ok_or_else(changed)?, None)
                    .await?;
            }
            Ok(())
        }
        Some("delete") => {
            let profile = stored::profile(ctx)?;
            let mut target = action["nativeTarget"].clone();
            target["sessionPath"] = action["path"].clone();
            target["device"] = json!(device);
            ipc::ipc_sessions_stop(profile.clone(), vec![target.clone()]).await?;
            ipc::delete_bot_session(profile, target).await?;
            Ok(())
        }
        _ => Err(changed()),
    }
}

async fn forget_project(ctx: &Ctx, folder: &str) -> R<()> {
    use crate::routines::sidebar_projects::ipc_command;
    let key = path_key(folder);
    let profile = stored::profile(ctx)?;
    let state = ipc_command(
        profile.clone(),
        vec![json!({"action":"get","registeredOnly":true})],
    )
    .await?
    .ok_or_else(changed)?;
    for project in state["projects"].as_array().ok_or_else(changed)? {
        if let Some(path) = project["path"]
            .as_str()
            .filter(|path| path_key(path) == key)
        {
            ipc_command(
                profile.clone(),
                vec![json!({"action":"remove","path":path})],
            )
            .await?;
        }
    }
    crate::prefs::update(&stored::prefs(ctx)?, "sidebar", |current| {
        let mut sidebar = current?.clone();
        let recent = sidebar.get_mut("workspaceLastUsed")?.as_object_mut()?;
        let count = recent.len();
        recent.retain(|path, _| path_key(path) != key);
        (recent.len() != count).then_some(sidebar)
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::dispatch as callback;
    use super::*;
    use crate::pool::{desktop_resume::test_desktop, state::Entry};
    use crate::prefs;

    #[tokio::test]
    async fn preview_lists_host_owned_tabs_and_rechecks_a_late_first_journal() {
        let (_profile, ctx) = test_desktop();
        let hosted = "paired";
        ctx.with(|p| {
            let mut entry = Entry::new(
                2,
                hosted.into(),
                pool::peer::HOST,
                "agent".into(),
                "ready".into(),
            );
            entry.cwd = Some("/courier".into());
            p.entries.push(entry);
        });
        let listed = callback(&ctx, "bots.hostedTabs", &json!({})).await.unwrap();
        assert_eq!(listed, json!([[hosted, "/courier", null]]));
        assert_eq!(
            plan(&ctx, hosted, None, false, &json!([])).unwrap()["kind"],
            "unsaved"
        );
        ctx.register_session_file(hosted, "/courier/new.jsonl")
            .await
            .unwrap();
        let listed = callback(&ctx, "bots.hostedTabs", &json!({})).await.unwrap();
        assert_eq!(listed, json!([[hosted, "/courier", "/courier/new.jsonl"]]));
        for method in ["bots.closeHosted", "bots.cleanupSession"] {
            let refusal = callback(&ctx, method, &json!({"session":hosted,"release":false}))
                .await
                .unwrap_err();
            assert_eq!(refusal.code, "unverified_session");
        }
        assert!(ctx.with(|p| p.entry(hosted).is_some()));
    }

    #[tokio::test]
    async fn deletion_releases_the_handed_session_and_forgets_only_the_bot_project() {
        let _lock = crate::ipc::TEST_LOCK.lock().await;
        let (dir, ctx) = test_desktop();
        let file = dir.path().join("prefs.json").to_string_lossy().into_owned();
        let folder = dir.path().join("courier").to_string_lossy().into_owned();
        let kept = dir
            .path()
            .join("ordinary.jsonl")
            .to_string_lossy()
            .into_owned();
        std::fs::write(&kept, "My original release notes").unwrap();
        ctx.with(|p| {
            p.desktop.as_mut().unwrap().inputs = json!({"prefs":file});
            let entry = &mut p.entries[0];
            entry.opened_by = Some("bot".into());
            entry.opened_by_session = Some("home.jsonl".into());
        });
        ctx.register_session_file("held", &kept).await.unwrap();
        let mut other = json!({"path":kept,"openedBySession":"home.jsonl","closedAt":5});
        let local = other.clone();
        other["device"] = json!("elsewhere");
        prefs::set(&file, stored::CLOSED, json!([local, other])).unwrap();
        callback(
            &ctx,
            "bots.cleanupSession",
            &json!({"session":kept,"release":true}),
        )
        .await
        .unwrap();
        ctx.with(|p| {
            let row = p.entry("held").unwrap();
            assert_eq!(row.session_file.as_ref(), Some(&kept));
            assert!(row.opened_by.is_none() && row.opened_by_session.is_none());
        });
        assert_eq!(
            std::fs::read_to_string(&kept).unwrap(),
            "My original release notes"
        );
        let closed = prefs::get(&file, stored::CLOSED).unwrap().unwrap();
        assert_eq!(closed.as_array().unwrap().len(), 1);
        assert_eq!(closed[0]["device"], "elsewhere");

        let (events, _output, _pushes) = crate::server::Events::capture();
        crate::routines::sidebar_projects::start_desktop(
            events,
            dir.path().into(),
            file.clone(),
            Vec::new(),
            None,
            |_, _| {},
        )
        .unwrap();
        let profile = stored::profile(&ctx).unwrap();
        let projects = crate::routines::sidebar_projects::ipc_command(
            profile,
            vec![json!({"action":"add","path":folder})],
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(projects["projects"][0]["path"], folder);
        prefs::set(
            &file,
            "sidebar",
            json!({"workspaceLastUsed":{(folder.clone()):5,"/ordinary":10}}),
        )
        .unwrap();
        callback(
            &ctx,
            "bots.forgetProject",
            &json!({"folder":format!("{folder}/")}),
        )
        .await
        .unwrap();
        assert_eq!(
            prefs::get(&file, "sidebarProjects").unwrap().unwrap()["projects"],
            json!([])
        );
        assert_eq!(
            prefs::get(&file, "sidebar").unwrap().unwrap()["workspaceLastUsed"],
            json!({"/ordinary":10})
        );
        prefs::flush(std::time::Duration::from_secs(2));
    }
}
