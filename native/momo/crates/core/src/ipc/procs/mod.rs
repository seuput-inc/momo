//! Desktop system requests use the connection of the signed-in shell (port zero).
mod banners;
use super::shell_request;
use super::{Handled, IpcContext};
use crate::server::Fault;
use crate::web::batch::NoticeKind;
pub(super) use banners::register;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::time::Duration;

/// The person must confirm any running work before even the first side effect.
/// No argument from a page can choose an installation, a launcher or an uninstaller.
pub(super) fn remove(ctx: IpcContext, _: Vec<Value>) -> Handled {
    Box::pin(async move {
        if !matches!(super::local_read_window(&ctx), Some(window) if window > 0) {
            return Err(Fault::new(
                "port_error",
                "Remove Momo from this computer runs on that computer's own window",
            ));
        }
        let dir = ctx
            .user_data
            .ok_or_else(|| Fault::new("no_profile", "Missing desktop profile"))?;
        let Some(packaged) =
            shell_request::<Option<bool>>("desktop.confirmRemoval", &json!({})).await?
        else {
            return Ok(Some(Value::Null));
        };
        let terminal = if let Some(service) = crate::aimemory::service::current_service()
            && service.state().wiring.terminal
        {
            if service.run_set_terminal(false).await.is_ok() {
                "removed"
            } else {
                "failed"
            }
        } else {
            "none"
        };
        let mut dirs = vec![dir.join("bin")];
        if packaged && std::env::var("MOMO_HEADLESS").as_deref() != Ok("1") {
            dirs.push(
                PathBuf::from(momo_base::run::bun_install_dir(&std::env::vars().collect()))
                    .join("bin"),
            );
        }
        shell_request("desktop.remove", &json!({"dirs":dirs, "terminal":terminal}))
            .await
            .map(Some)
    })
}

fn delivery_status(facts: Value) -> Option<Value> {
    if facts["muted"] == true {
        Some(json!("muted"))
    } else if facts["delivered"] == false {
        // A repeat or a quiet bot turn must stay silent even if the OS refused an earlier banner.
        Some(json!("dropped"))
    } else if facts["supported"] == false || facts["failing"] == true {
        Some(json!("blocked"))
    } else if facts["delivered"] == true {
        None
    } else {
        Some(facts) // Inspector override.
    }
}

fn muted(sidebar: &Value, session: Option<&str>, project: &str) -> bool {
    let listed = |key: &str| {
        sidebar[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|s| !s.is_empty())
    };
    session.is_some_and(|s| listed("mutedSessions").any(|item| item == s))
        || listed("mutedGroups").any(|folder| {
            project.strip_prefix(folder).is_some_and(|tail| {
                tail.is_empty() || folder.ends_with(['/', '\\']) || tail.starts_with(['/', '\\'])
            })
        })
}

/// The original reporter key is a sequence of UTF-16 code units. Never send
/// the tab, body or title to the shell's duplicate detector.
fn digest(scope: &str, title: &str, body: &str) -> String {
    let mut h = Sha256::new();
    for text in [scope, title, body] {
        h.update(
            text.encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>(),
        );
    }
    momo_base::hex(&h.finalize())
}

async fn needs_user(win: i64, tab: &str, ms: u64) -> bool {
    let timeout = Duration::from_millis(ms);
    let judge = async {
        let Ok(Some(crate::pool::CommandTarget::Local(_, lane))) =
            crate::pool::ipc_command_target(None, win, Some(tab.to_owned())).await
        else {
            return false;
        };
        let Ok(Some(raw)) = lane
            .bridge("judge_assist.needs_user", &json!({}), timeout)
            .await
        else {
            return false;
        };
        serde_json::from_str::<Value>(raw.get()).is_ok_and(|v| v["needsUser"] == true)
    };
    tokio::time::timeout(timeout, judge).await.unwrap_or(false)
        && (win < 0
            || shell_request::<Value>("win.facts", &json!({"win":win}))
                .await
                .is_ok_and(|facts| facts["focused"] == false && facts["destroyed"] == false))
}

async fn triage(ctx: IpcContext, payload: &Value) -> Result<Value, Fault> {
    let Some(title) = payload["title"].as_str() else {
        return Ok(json!({"delivered":false}));
    };
    let mut title = title.to_owned();
    let mut kind = serde_json::from_value::<NoticeKind>(payload["kind"].clone()).ok();
    let body = payload["body"].as_str().unwrap_or_default();
    let tab = payload["tabId"].as_str().filter(|s| !s.is_empty());
    let win = super::local_read_window(&ctx).unwrap_or_default();
    let mut scope = win.to_string();
    let mut judge = false;
    if let Some(tab) = tab
        && win != 0
    {
        let (sidebar, enabled) = crate::prefs::ipc::with_file(ctx.clone(), |file| {
            Ok((
                crate::prefs::get(file, "sidebar")?.unwrap_or_default(),
                crate::prefs::get(file, "judgeAssist")? != Some(json!(false)),
            ))
        })
        .await?;
        if let Some(target) = crate::pool::terminal_target(win, tab.to_owned()).await? {
            let state = crate::pool::ipc_resources(super::resources::PoolRequest::Notification(
                tab.to_owned(),
            ))
            .await?;
            if target.device.is_none() {
                let project = if sidebar["mutedGroups"]
                    .as_array()
                    .is_some_and(|g| !g.is_empty())
                {
                    crate::routines::sidebar_projects::worktrees()
                        .await
                        .unwrap_or_default()
                        .remove(&target.cwd)
                } else {
                    None
                };
                if muted(
                    &sidebar,
                    target.session_file.as_deref(),
                    project.as_deref().unwrap_or(&target.cwd),
                ) {
                    return Ok(json!({"muted":true}));
                }
                if let Some(kind) = kind
                    && let Some(port) = crate::procs::ipc::control_port(ctx.user_data.as_deref())
                    && let Ok(service) = crate::agentctl::service::instance(port)
                    && let Some(bot) = service.bot_of_folder(&target.cwd)
                {
                    let quiet = match kind {
                        NoticeKind::Ask => "permission",
                        NoticeKind::Completion => "done",
                        NoticeKind::Error => "failed",
                    };
                    if bot.quiet.iter().any(|s| s == quiet)
                        || (kind == NoticeKind::Completion && state["quiet"] == true)
                    {
                        return Ok(json!({"delivered":false}));
                    }
                }
                judge = enabled;
            }
            if state["shared"] == true {
                scope = format!("tab:{tab}");
            }
        }
    }
    let admission: Value = shell_request(
        "desktop.admitNotification",
        &json!({
            "digest":digest(&scope,&title,body),
            "now":crate::clock::wall_ms(),
            "completion":kind==Some(NoticeKind::Completion),
            "hasTabWindow":win!=0 && tab.is_some()
        }),
    )
    .await?;
    if admission["supported"] == false {
        return Ok(admission);
    }
    let plan = &admission["plan"];
    if plan == "drop" {
        return Ok(json!({"delivered":false}));
    }
    if judge
        && let Some(tab) = tab
        && let Some(ms) = plan["judgeTimeoutMs"].as_u64()
        && needs_user(win, tab, ms).await
    {
        title = admission["needsInput"]
            .as_str()
            .unwrap_or("{title}")
            .replace("{title}", &title);
        kind = Some(NoticeKind::Ask);
    }
    banners::deliver(
        win,
        json!({"tabId":tab,"kind":kind,"title":title,"body":body}),
    );
    Ok(json!({"delivered":true,"failing":admission["failing"]}))
}

pub(super) fn notify(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        if let Some(result) = crate::prefs::ipc::inspect(&ctx, "system:notify", &args, None).await?
        {
            return Ok(result);
        }
        let result = triage(ctx, args.first().unwrap_or(&Value::Null)).await?;
        if let Some(status) = delivery_status(result) {
            return Ok(Some(status));
        }
        let quiet = tokio::task::spawn_blocking(crate::notify_focus::quiet)
            .await
            .unwrap_or(false);
        Ok(Some(json!(if quiet { "quiet" } else { "shown" })))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_scope_and_muting_follow_javascript_text_and_path_boundaries() {
        assert_eq!(
            digest("tab:t1", "테스트", "🚀"),
            "266ea4e4af22fb965edcdebb93c610ad191925d33370b93034eb7b3ad8118581"
        );
        let prefs = json!({"mutedGroups":["/src", "C:\\data\\"],"mutedSessions":["/s/1"]});
        for folder in ["/src", "/src/a", r"C:\data\project"] {
            assert!(muted(&prefs, None, folder));
        }
        assert!(!muted(&prefs, None, "/src2"));
        assert!(muted(&prefs, Some("/s/1"), "/src2"));
        assert!(!muted(&prefs, Some("/s/11"), "/src2"));
    }

    #[tokio::test]
    async fn admission_receives_only_a_digest_and_a_repeat_never_reaches_the_banner() {
        use crate::ipc::windows;
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        let (events, _out, mut frames) = crate::server::Events::capture();
        windows::attach(&events).unwrap();
        let port = windows::SHELL.borrow().clone().unwrap();
        let ctx = IpcContext {
            caller: serde_json::from_value(json!({"key":"w1","window":1})).unwrap(),
            user_data: None,
        };
        let sent = tokio::spawn(notify(
            ctx,
            vec![json!({"title":"private","body":"message","kind":"completion"})],
        ));
        let frame = frames.recv().await.unwrap();
        let request: Value = serde_json::from_slice(frame.parts().0).unwrap();
        let data = &request["data"];
        assert_eq!(data["method"], "desktop.admitNotification");
        assert_eq!(
            data["args"],
            json!({"digest":digest("1","private","message"),"now":data["args"]["now"],"completion":true,"hasTabWindow":false})
        );
        crate::ports::apply_answer(
            &port,
            data["ask"].as_u64().unwrap(),
            Ok(r#"{"plan":"drop","failing":true}"#),
        );
        assert_eq!(sent.await.unwrap().unwrap(), Some(json!("dropped")));
        assert!(frames.try_recv().is_err());
        port.close();
        windows::SHELL.send_replace(None);
    }

    #[tokio::test]
    async fn a_paired_caller_cannot_remove_and_a_declined_removal_touches_nothing() {
        use crate::ipc::windows;
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        let (events, _out, mut frames) = crate::server::Events::capture();
        windows::attach(&events).unwrap();
        let port = windows::SHELL.borrow().clone().unwrap();
        let ctx = |caller| IpcContext {
            caller: serde_json::from_value(caller).unwrap(),
            user_data: Some("/profile".into()),
        };
        let denied = remove(ctx(json!({"key":"c","window":1,"connId":"phone"})), vec![])
            .await
            .unwrap_err();
        assert_eq!(denied.code, "port_error");
        assert!(frames.try_recv().is_err());
        let removed = tokio::spawn(remove(
            ctx(json!({"key":"w1","window":1})),
            vec![json!({"packaged":true})],
        ));
        let frame = frames.recv().await.unwrap();
        let request: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(request["data"]["method"], "desktop.confirmRemoval");
        assert_eq!(request["data"]["args"], json!({}));
        crate::ports::apply_answer(&port, request["data"]["ask"].as_u64().unwrap(), Ok("null"));
        assert_eq!(removed.await.unwrap().unwrap(), Some(Value::Null));
        assert!(frames.try_recv().is_err());
        port.close();
        windows::SHELL.send_replace(None);
    }

    #[test]
    fn only_a_delivered_banner_needs_the_focus_check() {
        for (facts, status) in [
            (json!({"muted":true}), "muted"),
            (json!({"supported":false}), "blocked"),
            (json!({"delivered":false,"failing":true}), "dropped"),
            (json!({"delivered":true,"failing":true}), "blocked"),
            (json!("quiet"), "quiet"),
        ] {
            assert_eq!(delivery_status(facts), Some(json!(status)));
        }
        assert_eq!(
            delivery_status(json!({"delivered":true,"failing":false})),
            None
        );
    }
}
