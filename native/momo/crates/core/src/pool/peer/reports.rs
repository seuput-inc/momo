//! A worker runs here, but the device that opened it owns the dispatch, the
//! parent and the mailbox. Use that view's authenticated link in both directions.
//! A second viewer of the same session can neither read nor acknowledge reports.
use super::{Ctx, Key, R, TABS, away, blocked, invalid, missing};
use crate::agentctl::service::{self, desktop::PORT, types::ToolOutcome};
use crate::pool::{desktop_control, desktop_paired};
use serde_json::{Value, json};
#[cfg(test)]
use std::time::Duration;

pub(super) struct Worker {
    parent: String,
}

pub(super) fn opener<'a>(key: &Key, params: &'a Value) -> R<Option<&'a str>> {
    let Some(id) = params.get("reportOpener") else {
        return Ok(None);
    };
    let parent = id
        .as_str()
        .filter(|s| (1..=128).contains(&s.len()) && *s != key.1)
        .ok_or_else(invalid)?;
    TABS.with_borrow(|book| {
        let view = book.views.get(key).ok_or_else(missing)?;
        if !view.owner || view.worker.as_ref().is_some_and(|w| w.parent != parent) {
            return Err(blocked());
        }
        Ok(Some(parent))
    })
}

pub(super) fn bind(key: &Key, id: u64, parent: &str) -> R<()> {
    TABS.with_borrow_mut(|book| {
        let view = book
            .views
            .get_mut(key)
            .filter(|v| v.id == id)
            .ok_or_else(missing)?;
        let worker = view.worker.get_or_insert_with(|| Worker {
            parent: parent.into(),
        });
        if worker.parent != parent {
            return Err(blocked());
        }
        Ok(())
    })?;
    load_kept(key);
    Ok(())
}

pub(super) fn replay(key: &Key) {
    TABS.with_borrow(|book| {
        if let Some(view) = book.views.get(key) {
            away::replay(view, &key.1);
        }
    });
    load_kept(key);
}

// The committed file, keyed by authenticated device and actual saved session,
// is the queue. The map only authorizes receipts and attachment reads.
pub(super) struct Kept {
    receipt: Value,
    args: Value,
    link: u64,
}

fn address(tab: &str, device: &str) -> Option<Value> {
    super::super::ctx_of(super::DESKTOP)?.with(|p| {
        let file = p.desktop.as_ref()?.profile.join("kept-host-calls.json");
        let session = p.entry(tab)?.session_file.as_deref()?;
        Some(json!({"file":file, "sessionPath":session,"device":device}))
    })
}

async fn queue(mut request: Value, op: &str) -> R<Value> {
    request["op"] = json!(op);
    crate::hub::desktop::call_desktop("remote.keptCalls", request).await
}

// An ordinary saved session can outlive the View that bound its worker.
// Item workers must always return through their managed receipt and bind.
fn can_replay(view: &super::View, rtab: &str) -> bool {
    view.owner
        && (view.worker.is_some()
            || (!view.fresh && !crate::remote::devices::tab::is_item_tab(rtab)))
}

#[test]
fn a_saved_report_does_not_authorize_a_viewer_or_an_unbound_item() {
    let mut view = super::View::new("test-report", crate::remote::next_id(), None, false);
    assert!(!can_replay(&view, "ordinary"));
    view.owner = true;
    view.fresh = true;
    assert!(!can_replay(&view, "ordinary"));
    view.fresh = false;
    assert!(can_replay(&view, "ordinary"));
    assert!(!can_replay(&view, "item-0123456789abcdef0123456789abcdef"));
}

fn load_kept(key: &Key) {
    let Some((id, link, source)) = TABS.with_borrow(|book| {
        let v = book.views.get(key).filter(|v| can_replay(v, &key.1))?;
        Some((v.id, v.link?, address(&v.tab, &key.0)?))
    }) else {
        return;
    };
    let key = key.clone();
    crate::hub::spawn(async move {
        let Ok(Value::Array(rows)) = queue(source.clone(), "list").await else {
            return;
        };
        TABS.with_borrow_mut(|book| {
            let Some(view) = book.views.get_mut(&key).filter(|v| {
                v.id == id
                    && v.link == Some(link)
                    && can_replay(v, &key.1)
                    && address(&v.tab, &key.0).as_ref() == Some(&source)
            }) else {
                return;
            };
            for row in rows {
                let Some(parent) = row["arguments"]["opener"].as_str() else {
                    continue;
                };
                let args = &row["arguments"]["args"];
                if row["toolName"] != "momo_report"
                    || !(1..=128).contains(&parent.len())
                    || !args.is_object()
                    || !args["to"].is_null()
                    || view.worker.as_ref().is_some_and(|w| w.parent != parent)
                {
                    continue;
                }
                let mut receipt = source.clone();
                receipt["id"] = row["id"].clone();
                let token = view
                    .kept_reports
                    .iter()
                    .find_map(|(id, k)| (k.receipt == receipt).then_some(*id))
                    .unwrap_or_else(crate::remote::next_id);
                if view
                    .kept_reports
                    .get(&token)
                    .is_some_and(|k| k.link == link)
                {
                    continue;
                }
                view.kept_reports.insert(
                    token,
                    Kept {
                        receipt,
                        args: args.clone(),
                        link,
                    },
                );
                let payload = json!({"id":token,"opener":parent,"args":args});
                view.emit(&key.1, "workerReport", &payload);
            }
        });
    });
}

// resolve_attachments reads on the reporting computer. The opener can ask
// only for an attachment the worker itself named in a still-pending report.
pub(super) fn requested_attachment(key: &Key, cmd: &Value) -> bool {
    let Some(mut item) = cmd.as_object().cloned() else {
        return false;
    };
    item.remove("type");
    if item.len() != 1 || !(item.contains_key("path") || item.contains_key("image")) {
        return false;
    }
    let item = Value::Object(item);
    let live = TABS.with_borrow(|book| {
        book.views
            .get(key)
            .is_some_and(|v| away::requested_attachment(v.id, &item))
    });
    live || kept_attachment(key, &item)
}

/// The folder a session here handed over, asked for by the computer that runs its call.
pub(super) fn named_folder(key: &Key, path: &str) -> away::Named {
    let item = json!({"path":path});
    let named = TABS.with_borrow(|book| {
        book.views
            .get(key)
            .map_or(away::Named::No, |v| away::named_attachment(v.id, &item))
    });
    match named {
        away::Named::No if kept_attachment(key, &item) => away::Named::Now(None),
        named => named,
    }
}

fn kept_attachment(key: &Key, item: &Value) -> bool {
    TABS.with_borrow(|book| {
        book.views.get(key).is_some_and(|v| {
            v.kept_reports.values().any(|k| {
                Some(k.link) == v.link
                    && address(&v.tab, &key.0)
                        .is_some_and(|source| source["sessionPath"] == k.receipt["sessionPath"])
                    && k.args["attachments"]
                        .as_array()
                        .is_some_and(|items| items.contains(item))
            })
        })
    })
}

pub(super) async fn answer(key: &Key, frame: &Value) -> R<Value> {
    let id = frame["id"].as_u64().ok_or_else(invalid)?;
    let outcome: ToolOutcome =
        serde_json::from_value(frame["result"].clone()).map_err(|_| invalid())?;
    let kept = TABS.with_borrow_mut(|book| {
        let view = book.views.get_mut(key).filter(|v| v.owner)?;
        let record = view.kept_reports.get(&id)?;
        if Some(record.link) != view.link
            || address(&view.tab, &key.0)?["sessionPath"] != record.receipt["sessionPath"]
        {
            return None;
        }
        view.kept_reports.remove(&id)
    });
    let Some(kept) = kept else {
        return away::answer(key, frame);
    };
    if !outcome.is_error {
        queue(kept.receipt, "settle").await?;
    }
    Ok(Value::Null)
}

pub(in crate::pool) async fn report(tab: &str, args: &Value) -> R<Value> {
    let Some((key, owner, parent, request)) = TABS.with_borrow(|book| {
        let (key, view) = book.views.iter().find(|(_, v)| v.owner && v.tab == tab)?;
        let worker = view.worker.as_ref()?;
        let payload = json!({"id":crate::remote::next_id(),"opener":worker.parent,"args":args});
        Some((
            key.clone(),
            view.id,
            worker.parent.clone(),
            away::start(view, &key.1, payload),
        ))
    }) else {
        return Ok(Value::Null);
    };
    let ctx = super::super::ctx_of(super::DESKTOP).ok_or_else(missing)?;
    if let Some(outcome) = request?.wait(away::notice(&ctx)).await? {
        return Ok(json!(outcome));
    }
    let mut save = address(tab, &key.0).ok_or_else(missing)?;
    save["id"] = json!(crate::web::uploads::uuid());
    save["toolName"] = json!("momo_report");
    save["arguments"] = json!({"opener":parent,"args":args});
    queue(save, "keep").await?;
    // A tab.open (including adoption under a new rtab) could have crossed
    // the disk commit and read the previous queue.
    if let Some(current) = TABS.with_borrow(|book| {
        book.views
            .iter()
            .find_map(|(key, v)| (v.id == owner).then(|| key.clone()))
    }) {
        load_kept(&current);
    }
    let device = away::device_name(&ctx, &key.0);
    Ok(json!(ToolOutcome {
        text: format!("Kept for {device}. The report will be delivered when it reconnects."),
        is_error: false
    }))
}

// Never let an incoming event select another tab, a tool, or a local attachment.
// The original child's own opener is authoritative even after re-attaching.
async fn deliver(ctx: &Ctx, tab: &str, payload: &Value) -> R<ToolOutcome> {
    let args = &payload["args"];
    if !args.is_object() || !args["to"].is_null() {
        return Err(blocked());
    }
    desktop_control::refresh(ctx).await?;
    let ctl = service::instance(PORT)?;
    let state = ctl.host.state();
    let parent = state.parent_of(tab).ok_or_else(blocked)?;
    let expected = payload["opener"].as_str().ok_or_else(invalid)?;
    if !state
        .tabs
        .iter()
        .any(|t| t.tab_id == tab && t.device.is_some() && t.auto_closable && !t.viewing)
        || (parent != expected && !ctx.former_tab_ids(parent).iter().any(|id| id == expected))
    {
        return Err(blocked());
    }
    Ok(ctl.run(tab, "momo_report", args.clone(), None).await)
}

pub(in crate::pool) fn receive_report(ctx: &Ctx, tab: &str, payload: &Value) {
    let Some(peer) = ctx.with(|p| p.entry(tab)?.remote_tab()) else {
        return;
    };
    let (ctx, tab, payload) = (ctx.clone(), tab.to_owned(), payload.clone());
    // The mailbox can ask for this tab's transcript. Never hold its event drain.
    crate::hub::spawn(async move {
        let result = deliver(&ctx, &tab, &payload)
            .await
            .unwrap_or_else(|err| ToolOutcome {
                text: err.message,
                is_error: true,
            });
        let frame = json!({"type":"workerReportResult","id":payload["id"],"result":result});
        let _ = desktop_paired::answer(peer, frame).await;
    });
}

// Exercise both ends of the production control service in one process. The
// loopback client supplies the tab.event drain and tab.sideChannel reply.
#[cfg(test)]
pub(crate) fn test_worker_reports(
    wire: &mut crate::remote::devices::routes::Loopback,
) -> impl Future<Output = ()> + '_ {
    // Keep the enclosing desktop test's future independent of the socket exchanges.
    Box::pin(worker_reports(wire))
}

#[cfg(test)]
async fn worker_reports(wire: &mut crate::remote::devices::routes::Loopback) {
    use crate::agentctl::{
        journal::system_clock,
        service::{
            AgentControl,
            host::{Caps, Services},
            tuning::Tuning,
        },
    };
    use crate::pool::{DESKTOP, on_pool, state::Entry};
    let key = (wire.peer.clone(), "r2".to_owned());
    let device = wire.host.clone();
    let (bridge, mut received) = crate::sidecar::register_test_bridge_lane("report-parent");
    let (ctl, hosted) = on_pool(Some(DESKTOP), move |ctx| {
        Box::pin(async move {
            let ctx = ctx.unwrap();
            let hosted = TABS.with_borrow(|book| book.views[&key].tab.clone());
            let events = ctx.with(|p| {
                let child = p.entry_mut(&hosted).unwrap();
                child.status = "ready".into();
                let parent = p.entry_mut("paired-holder").unwrap();
                parent.backend = Some(crate::agent::BackendId::Omp);
                parent.local_lane = crate::sidecar::local_lane("report-parent");
                parent.title = Some(Some("parent".into()));
                let mut worker =
                    Entry::new(p.next_seq(), "r2".into(), 7, "agent".into(), "ready".into());
                worker.agent_opened = true;
                worker.device = Some(device);
                worker.cwd = Some(r"C:\Users\admin".into());
                p.entries.push(worker);
                p.bind_opener("r2", "paired-holder").unwrap();
                p.desktop.as_ref().unwrap().events.clone()
            });
            let port = crate::ports::Port::open(&events, PORT, Default::default()).unwrap();
            let ctl = AgentControl::new(
                port,
                Caps {
                    services: Services::Desktop,
                    ..Default::default()
                },
                &Default::default(),
                Tuning {
                    mail_coalesce_ms: 0,
                    ..Default::default()
                },
                system_clock(),
            )
            .unwrap();
            ctl.host.port().test_attach(desktop_control::test_invoke);
            service::test_register(PORT, ctl.clone());
            desktop_control::refresh(&ctx).await.unwrap();
            ctl.mailbox.seed("r2", 1);
            (ctl, hosted)
        })
    })
    .await
    .unwrap();
    struct Cleanup;
    impl Drop for Cleanup {
        fn drop(&mut self) {
            if let Ok(c) = service::instance(PORT) {
                c.host.port().close();
            }
            service::test_unregister(PORT);
            crate::sidecar::unregister_test_lane("report-parent");
        }
    }
    let _cleanup = Cleanup;
    for kind in ["progress", "question", "blocked", "done"] {
        let args = json!({"kind":kind,"text":format!("Windows {kind}"),"dispatch":"d1"});
        let call = ctl.run(&hosted, "momo_report", args.clone(), None);
        let exchange = async {
            let msg = wire.tab_event("r2", "workerReport").await;
            assert_eq!(msg["args"], args);
            assert_eq!(msg["opener"], "paired-holder");
            let denied = wire
                .request(
                    "tab.command",
                    json!({"rtab":"r2",
                "command":{"type":"agent_control_attachment","path":"unrequested.txt"}}),
                )
                .await;
            assert_eq!(denied["error"]["code"], "remote_blocked");
            if kind == "question" {
                wire.reconnect().await;
                let opened = wire
                    .request("tab.open", json!({"rtab":"r2","hostToolCalls":true}))
                    .await;
                assert_eq!(opened["ok"], true, "{opened}");
                assert_eq!(wire.tab_event("r2", "workerReport").await, msg);
            }
            let frame = on_pool(Some(DESKTOP), move |ctx| {
                Box::pin(async move {
                    let ctx = ctx.unwrap();
                    assert!(deliver(&ctx, "paired-holder", &msg).await.is_err());
                    let result = deliver(&ctx, "r2", &msg).await.unwrap();
                    json!({"type":"workerReportResult","id":msg["id"],"result":result})
                })
            })
            .await
            .unwrap();
            let reply = wire
                .request("tab.sideChannel", json!({"rtab":"r2","frame":frame}))
                .await;
            assert_eq!(reply["ok"], true, "{reply}");
        };
        let (outcome, ()) = tokio::join!(call, exchange);
        assert!(!outcome.is_error, "{}", outcome.text);
        let (method, mail) = tokio::time::timeout(Duration::from_secs(5), received.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(method, "agent_control.mail");
        assert_eq!(mail["details"]["kind"], kind);
        assert_eq!(mail["details"]["dispatch"], "d1");
        assert_eq!(mail["details"]["from"], "r2");
        assert_eq!(mail["triggerTurn"], kind != "progress");
    }
    Box::pin(away_calls(wire, &ctl, hosted, &mut received)).await;
    bridge.abort();
}

#[cfg(test)]
async fn away_calls(
    wire: &mut crate::remote::devices::routes::Loopback,
    ctl: &service::AgentControl,
    hosted: String,
    received: &mut tokio::sync::mpsc::UnboundedReceiver<(String, Value)>,
) {
    use crate::pool::{DESKTOP, on_pool};
    use crate::remote::devices::routes::Loopback;
    // Each unboxed socket read puts its receive buffer on the stack of the
    // whole desktop test. Build each one in a small separate frame.
    fn event<'a>(wire: &'a mut Loopback, name: &'static str) -> impl Future<Output = Value> + 'a {
        Box::pin(wire.tab_event("r2", name))
    }
    fn attach(wire: &mut Loopback) -> impl Future<Output = Value> + '_ {
        Box::pin(wire.request("tab.open", json!({"rtab":"r2","hostToolCalls":true})))
    }
    fn answer(wire: &mut Loopback, args: Value) -> impl Future<Output = Value> + '_ {
        Box::pin(wire.request("tab.sideChannel", args))
    }

    // v0.18.17 opens a real link but never advertises a host-tool executor.
    Box::pin(wire.reconnect()).await;
    assert_eq!(
        Box::pin(wire.request("tab.open", json!({"rtab":"r2"}))).await["ok"],
        true
    );
    let caller = hosted.clone();
    let legacy = on_pool(Some(DESKTOP), move |ctx| {
        Box::pin(async move {
            let call = service::CallId {
                id: "legacy".into(),
                resent: false,
                local_session: None,
            };
            tokio::time::timeout(
                Duration::from_secs(3),
                away::run(
                    &ctx.unwrap(),
                    &service::instance(PORT).unwrap(),
                    &caller,
                    "momo_sessions",
                    json!({}),
                    call,
                ),
            )
            .await
            .expect("a connected older device never answers hostToolCall")
            .unwrap()
        })
    })
    .await
    .unwrap();
    assert!(!legacy.is_error, "{}", legacy.text);
    Box::pin(wire.reconnect()).await;
    assert_eq!(attach(wire).await["ok"], true);
    let caller = hosted.clone();
    let session = on_pool(Some(DESKTOP), move |ctx| {
        Box::pin(async move {
            let ctx = ctx.unwrap();
            ctx.with(|p| {
                let desktop = p.desktop.as_mut().unwrap();
                desktop.inputs["hostWaitMs"] = json!(1);
                let session = desktop
                    .profile
                    .join("worker.jsonl")
                    .to_string_lossy()
                    .into_owned();
                p.entry_mut(&caller).unwrap().session_file = Some(session.clone());
                session
            })
        })
    })
    .await
    .unwrap();
    let caller = hosted.clone();
    let run = on_pool(Some(DESKTOP), move |ctx| {
        Box::pin(async move {
            let ctx = ctx.unwrap();
            let ctl = service::instance(PORT).unwrap();
            let call = service::CallId {
                id: "report-call".into(),
                resent: false,
                local_session: None,
            };
            away::host_task(&caller, "report-call", async {
                let _ = away::run(
                    &ctx,
                    &ctl,
                    &caller,
                    "momo_report",
                    json!({"kind":"progress","text":"cancel this"}),
                    call,
                )
                .await;
            })
            .await;
        })
    });
    let cancel = async {
        let report = event(wire, "workerReport").await;
        assert!(report["id"].is_number());
        let key = (wire.peer.clone(), "r2".to_owned());
        on_pool(Some(DESKTOP), move |ctx| {
            Box::pin(async move {
                let ctx = ctx.unwrap();
                let (tab, view) = TABS.with_borrow(|book| {
                    let v = &book.views[&key];
                    (v.tab.clone(), v.id)
                });
                assert!(away::pending(view));
                let prior = ctx.with(|p| {
                    p.entry_mut(&tab)
                        .unwrap()
                        .page
                        .lane
                        .replace("worker".into())
                });
                for (id, target, pending) in [
                    ("report-call", "unrelated", true),
                    ("cancel", "report-call", false),
                ] {
                    crate::pool::desktop_events::frame(
                        &ctx,
                        &tab,
                        "worker",
                        &json!({}),
                        &json!({"type":"host_tool_cancel","id":id,"targetId":target}),
                    );
                    assert_eq!(away::pending(view), pending);
                }
                ctx.with(|p| p.entry_mut(&tab).unwrap().page.lane = prior);
            })
        })
        .await
        .unwrap();
        let late = json!({"type":"workerReportResult","id":report["id"],"result":{"text":"late","isError":false}});
        assert_eq!(
            answer(wire, json!({"rtab":"r2","frame":late})).await["error"]["code"],
            "remote_blocked"
        );
    };
    let (joined, ()) = tokio::join!(run, cancel);
    joined.unwrap();
    let caller = hosted.clone();
    let run = on_pool(Some(DESKTOP), move |ctx| {
        Box::pin(async move {
            let call = service::CallId {
                id: "handed".into(),
                resent: false,
                local_session: None,
            };
            away::run(
                &ctx.unwrap(),
                &service::instance(PORT).unwrap(),
                &caller,
                "momo_sessions",
                json!({}),
                call,
            )
            .await
            .unwrap()
        })
    });
    let return_call = async {
        let first = event(wire, "hostToolCall").await;
        assert_eq!(first["resent"], false);
        assert_eq!(first["id"], "handed");
        let key = (wire.peer.clone(), "r2".to_owned());
        let facts = on_pool(Some(DESKTOP), move |ctx| {
            Box::pin(async move {
                let tab = TABS.with_borrow_mut(|b| {
                    let v = b.views.get_mut(&key).unwrap();
                    v.detach();
                    v.tab.clone()
                });
                tokio::time::timeout(Duration::from_secs(3), async {
                    while !crate::pool::waits_for_device(&tab) {
                        tokio::task::yield_now().await;
                    }
                })
                .await
                .unwrap();
                let ctx = ctx.unwrap();
                let prefs = ctx.with(|p| p.desktop.as_ref().unwrap().profile.join("prefs.json"));
                let sharing = |enabled: bool| {
                    crate::prefs::set(
                        prefs.to_str().unwrap(),
                        "remote.hostEnabled",
                        json!(enabled),
                    )
                    .unwrap();
                };
                // A pending call cannot bring back a device name once sharing is off.
                sharing(false);
                let hidden = ctx.summary_facts(&tab, None).await.unwrap();
                assert!(hidden.get("openFor").is_none());
                assert!(hidden.get("waitsForDevice").is_none());
                sharing(true);
                ctx.summary_facts(&tab, None).await.unwrap()
            })
        })
        .await
        .unwrap();
        Box::pin(wire.reconnect()).await;
        assert_eq!(attach(wire).await["ok"], true);
        let resent = event(wire, "hostToolCall").await;
        assert_eq!(resent["resent"], true);
        assert_eq!(resent["id"], first["id"]);
        let frame = json!({"type":"host_tool_result","id":"handed","result":{"text":"on the device","isError":false}});
        let mut wrong = frame.clone();
        wrong["id"] = json!("other");
        assert_eq!(
            answer(wire, json!({"rtab":"r2","frame":wrong})).await["error"]["code"],
            "remote_blocked"
        );
        let reply = json!({"rtab":"r2","frame":frame});
        assert_eq!(answer(wire, reply.clone()).await["ok"], true);
        assert_eq!(answer(wire, reply).await["error"]["code"], "remote_blocked");
        assert_eq!(facts["openFor"], "Laptop");
        assert_eq!(facts["waitsForDevice"], "Laptop");
    };
    let (result, ()) = tokio::join!(run, return_call);
    assert_eq!(result.unwrap().text, "on the device");

    let child = momo_base::snowflake::next();
    Box::pin(child_followups(wire, &hosted, &child, Some("Opened child"))).await;
    // No child id exists yet when the slot request is acknowledged.
    Box::pin(child_followups(
        wire,
        &hosted,
        &momo_base::snowflake::next(),
        Some("Queued"),
    ))
    .await;

    let key = (wire.peer.clone(), "r2".to_owned());
    let source = on_pool(Some(DESKTOP), move |_| {
        Box::pin(async move {
            TABS.with_borrow_mut(|book| {
                let v = book.views.get_mut(&key).unwrap();
                assert!(!crate::pool::waits_for_device(&v.tab));
                v.detach();
                address(&v.tab, &key.0).unwrap()
            })
        })
    })
    .await
    .unwrap();
    assert_eq!(source["sessionPath"], session);
    // A call no connection had is the only one the host window can run.
    let caller = hosted.clone();
    let local = on_pool(Some(DESKTOP), move |ctx| {
        Box::pin(async move {
            let ctx = ctx.unwrap();
            ctx.with(|p| p.entry_mut(&caller).unwrap().viewers.push(7));
            let call = service::CallId {
                id: "not-handed".into(),
                resent: false,
                local_session: None,
            };
            let answer = away::run(
                &ctx,
                &service::instance(PORT).unwrap(),
                &caller,
                "momo_sessions",
                json!({}),
                call,
            )
            .await
            .unwrap();
            ctx.with(|p| p.entry_mut(&caller).unwrap().viewers.retain(|w| *w != 7));
            answer
        })
    })
    .await
    .unwrap();
    assert!(!local.is_error, "{}", local.text);
    assert!(local.text.contains("carried this out"), "{}", local.text);
    let args = json!({"kind":"note","text":"while away"});
    let result = ctl.run(&hosted, "momo_report", args.clone(), None).await;
    assert!(!result.is_error, "{}", result.text);
    assert!(result.text.contains("Kept for"), "{}", result.text);
    assert_eq!(
        queue(source.clone(), "list").await.unwrap()[0]["arguments"]["args"],
        args
    );
    let mut other = source.clone();
    other["device"] = json!("wrong-peer");
    assert_eq!(queue(other, "list").await.unwrap(), json!([]));
    assert!(received.try_recv().is_err());
    Box::pin(wire.reconnect()).await;
    assert_eq!(attach(wire).await["ok"], true);
    let unacknowledged = event(wire, "workerReport").await;
    assert_eq!(unacknowledged["args"], args);
    let restored = hosted.clone();
    // A relaunch recovers ownership of the saved session, never worker privileges.
    let key = (wire.peer.clone(), "r2".to_owned());
    on_pool(Some(DESKTOP), move |ctx| {
        Box::pin(async move {
            assert!(
                ctx.unwrap()
                    .summary_facts(&hosted, None)
                    .await
                    .unwrap()
                    .get("waitsForDevice")
                    .is_none()
            );
            TABS.with_borrow_mut(|book| {
                let v = book.views.get_mut(&key).unwrap();
                *v = super::View::new(&v.tab, v.id, None, true);
            });
        })
    })
    .await
    .unwrap();
    Box::pin(wire.reconnect()).await;
    assert_eq!(attach(wire).await["ok"], true);
    let msg = event(wire, "workerReport").await;
    assert_ne!(msg["id"], unacknowledged["id"]);
    let key = (wire.peer.clone(), "r2".to_owned());
    assert_eq!(msg["args"], args);
    let frame = on_pool(Some(DESKTOP), move |ctx| {
        Box::pin(async move {
            TABS.with_borrow(|book| {
                let v = &book.views[&key];
                assert!(!v.fresh && v.worker.is_none());
            });
            let result = deliver(&ctx.unwrap(), "r2", &msg).await.unwrap();
            assert!(!result.is_error, "{}", result.text);
            json!({"type":"workerReportResult","id":msg["id"],"result":result})
        })
    })
    .await
    .unwrap();
    assert_eq!(
        answer(wire, json!({"rtab":"r2","frame":frame})).await["ok"],
        true
    );
    assert_eq!(queue(source, "list").await.unwrap(), json!([]));
    let (_, mail) = tokio::time::timeout(Duration::from_secs(5), received.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(mail["details"]["kind"], "note");
    Box::pin(wire.reconnect()).await;
    assert_eq!(attach(wire).await["ok"], true);
    assert!(received.try_recv().is_err());
    Box::pin(child_followups(wire, &restored, &child, None)).await;
}

#[cfg(test)]
async fn child_followups(
    wire: &mut crate::remote::devices::routes::Loopback,
    hosted: &str,
    child: &str,
    opening: Option<&str>,
) {
    use crate::pool::{DESKTOP, on_pool};
    for (name, args) in [
        ("momo_session_open", json!({"message":"start"})),
        (
            "momo_session_result",
            json!({"sessions":[child],"wait":false}),
        ),
        (
            "momo_session_send",
            json!({"session":child,"message":"next"}),
        ),
        ("momo_session_stop", json!({"session":child})),
    ] {
        let text = if name == "momo_session_open" {
            let Some(opening) = opening else { continue };
            opening
        } else {
            "device response"
        };
        let caller = hosted.to_owned();
        let given = args.clone();
        let run = on_pool(Some(DESKTOP), move |ctx| {
            Box::pin(async move {
                let call = service::CallId {
                    id: name.into(),
                    resent: false,
                    local_session: None,
                };
                away::run(
                    &ctx.unwrap(),
                    &service::instance(PORT).unwrap(),
                    &caller,
                    name,
                    given,
                    call,
                )
                .await
            })
        });
        tokio::pin!(run);
        let msg = tokio::select! {
            early = &mut run => panic!("{name} stayed on the host: {early:?}"),
            msg = Box::pin(wire.tab_event("r2", "hostToolCall")) => msg,
        };
        assert_eq!(msg["toolName"], name);
        assert_eq!(msg["arguments"], args);
        let frame = json!({"type":"host_tool_result","id":msg["id"],
            "result":{"text":text,"isError":false}});
        let reply =
            Box::pin(wire.request("tab.sideChannel", json!({"rtab":"r2","frame":frame}))).await;
        assert_eq!(reply["ok"], true);
        assert_eq!(run.await.unwrap().unwrap().text, text);
    }
}
