//! A worker runs here, but the device that opened it owns the dispatch, the
//! parent and the mailbox. Use that view's authenticated link in both directions.
//! A second viewer of the same session can neither read nor acknowledge reports.
use super::{Ctx, Fault, Key, R, TABS, blocked, invalid, missing};
use crate::agentctl::service::{self, desktop::PORT, types::ToolOutcome};
use crate::pool::{desktop_control, desktop_paired};
use serde_json::{Value, json};
use std::{collections::BTreeMap, time::Duration};
use tokio::sync::oneshot;

pub(super) struct Worker {
    parent: String,
    pending: BTreeMap<u64, (Value, oneshot::Sender<ToolOutcome>)>,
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
            pending: BTreeMap::new(),
        });
        if worker.parent != parent {
            return Err(blocked());
        }
        Ok(())
    })
}

pub(super) fn replay(key: &Key) {
    TABS.with_borrow(|book| {
        if let Some(view) = book.views.get(key)
            && let Some(worker) = &view.worker
        {
            for (payload, _) in worker.pending.values() {
                view.emit(&key.1, "workerReport", payload);
            }
        }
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
    TABS.with_borrow(|book| {
        book.views
            .get(key)
            .and_then(|view| view.worker.as_ref())
            .is_some_and(|worker| {
                worker.pending.values().any(|(payload, _)| {
                    payload["args"]["attachments"]
                        .as_array()
                        .is_some_and(|items| items.contains(&item))
                })
            })
    })
}

pub(super) fn answer(key: &Key, frame: &Value) -> R<Value> {
    let id = frame["id"].as_u64().ok_or_else(invalid)?;
    let outcome = serde_json::from_value(frame["result"].clone()).map_err(|_| invalid())?;
    let (_, tx) = TABS
        .with_borrow_mut(|book| {
            book.views
                .get_mut(key)?
                .worker
                .as_mut()?
                .pending
                .remove(&id)
        })
        .ok_or_else(blocked)?;
    let _ = tx.send(outcome);
    Ok(Value::Null)
}

pub(in crate::pool) async fn report(tab: &str, args: &Value) -> R<Value> {
    let id = crate::remote::next_id();
    let Some(rx) = TABS.with_borrow_mut(|book| {
        let ((_, rtab), view) = book
            .views
            .iter_mut()
            .find(|(_, v)| v.owner && v.tab == tab)?;
        let worker = view.worker.as_mut()?;
        let (tx, rx) = oneshot::channel();
        let payload = json!({"id":id,"opener":worker.parent,"args":args});
        worker.pending.insert(id, (payload.clone(), tx));
        view.emit(rtab, "workerReport", &payload);
        Some(rx)
    }) else {
        return Ok(Value::Null);
    };
    let answer = tokio::time::timeout(Duration::from_secs(60), rx).await;
    match answer {
        Ok(Ok(result)) => Ok(json!(result)),
        Ok(Err(_)) => Err(missing()),
        Err(_) => {
            TABS.with_borrow_mut(|book| {
                for view in book.views.values_mut().filter(|v| v.tab == tab) {
                    if let Some(worker) = &mut view.worker {
                        worker.pending.remove(&id);
                    }
                }
            });
            Err(Fault::new(
                "remote_timeout",
                "The opener did not confirm the report. Retry with the same report id.",
            ))
        }
    }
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
pub(crate) async fn test_worker_reports(wire: &mut crate::remote::devices::routes::Loopback) {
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
                let opened = wire.request("tab.open", json!({"rtab":"r2"})).await;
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
    bridge.abort();
}
