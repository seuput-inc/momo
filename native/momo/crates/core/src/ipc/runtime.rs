//! Renderer marks reach main through the IPC port for a sample on the same monotonic clock as host marks.
//! The core admits each mark and builds its `logs.runtime` report. Main carries the checkpoint across restarts.

use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::ipc::port::IpcPort;
use crate::ipc::{Handled, IpcContext};
use crate::server::{Fault, Registry, Reply};

static PORT: IpcPort = IpcPort::new(
    "runtime_unavailable",
    "Runtime logging IPC service is not connected",
);

pub(super) fn register(registry: &mut Registry) {
    registry.add("runtime.startupMark", |call| {
        Box::pin(async move { startup_mark(call.params()?) })
    });
    registry.add("runtime.ipcPort", |call| PORT.open_call(call));
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Mark {
    written: Vec<String>,
    mark: String,
    elapsed: f64,
    #[serde(default)]
    details: Map<String, Value>,
}

const RENDERER_STARTUP_MARKS: &[&str] =
    &["renderer-mounted", "first-run-check", "first-run-visible"];

fn startup_mark(mut sample: Mark) -> Result<Reply, Fault> {
    if sample.written.contains(&sample.mark) {
        return Reply::json(&Value::Null);
    }
    sample
        .details
        .insert("sinceLaunchMs".into(), json!(sample.elapsed.round() as u64));
    let phase = if sample.mark == "first-run-check" {
        "running"
    } else {
        "startup"
    };
    sample.written.push(sample.mark.clone());
    Reply::json(&json!({
        "written": sample.written, "phase": phase,
        "report": {"source": "startup-timing", "message": sample.mark, "details": sample.details}
    }))
}

pub(super) fn ipc_startup_mark(ctx: IpcContext, args: Vec<Value>) -> Handled {
    if args
        .first()
        .and_then(Value::as_str)
        .is_some_and(|name| RENDERER_STARTUP_MARKS.contains(&name))
    {
        PORT.ask_void("startupMark", ctx, args)
    } else {
        Box::pin(async { Ok(None) })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::*;
    use crate::ipc::Caller;
    use crate::ports::{Port, apply_answer};
    use crate::server::Events;

    fn ctx(window: Option<i64>, conn_id: Option<&str>) -> IpcContext {
        IpcContext {
            caller: Caller {
                key: match conn_id {
                    Some(id) => format!("c{id}"),
                    None => format!("w{}", window.unwrap_or(0)),
                },
                window,
                conn_id: conn_id.map(str::to_owned),
                device_id: None,
                schedule_reservation_id: None,
                native_window: None,
            },
            user_data: None,
        }
    }

    #[test]
    fn records_each_launch_mark_once_on_the_supplied_clock() {
        let mut written = json!([]);
        for (name, phase) in [
            ("omp-resolved", "startup"),
            ("renderer-mounted", "startup"),
            ("first-run-check", "running"),
            ("first-run-visible", "startup"),
        ] {
            let sample = |written: &Value| {
                let params = json!({
                    "mark": name, "elapsed": 12.5, "written": written,
                    "details": {"ok": true, "sinceLaunchMs": 0}
                });
                serde_json::from_value(params).unwrap()
            };
            let answer: Value =
                serde_json::from_str(startup_mark(sample(&written)).unwrap().result.get()).unwrap();
            assert_eq!(answer["phase"], phase);
            assert_eq!(
                answer["report"],
                json!({
                    "source": "startup-timing", "message": name, "details": {"ok": true, "sinceLaunchMs": 13}
                })
            );
            written = answer["written"].clone();
            assert_eq!(startup_mark(sample(&written)).unwrap().result.get(), "null");
        }
    }

    #[tokio::test]
    async fn forwards_startup_mark_over_port() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        PORT.replace(None);

        for value in [
            Value::Null,
            json!(["renderer-mounted"]),
            json!("app-ready"),
            json!("other"),
        ] {
            assert!(
                ipc_startup_mark(ctx(Some(1), None), vec![value])
                    .await
                    .unwrap()
                    .is_none()
            );
        }
        for name in ["renderer-mounted", "first-run-check", "first-run-visible"] {
            assert_eq!(
                ipc_startup_mark(ctx(Some(1), None), vec![json!(name)])
                    .await
                    .err()
                    .unwrap()
                    .code,
                "runtime_unavailable"
            );
        }

        let (events, _tx, mut frames) = Events::capture();
        let port = Port::open(&events, 93_203, Value::Null).unwrap();
        PORT.replace(Some(Arc::clone(&port)));

        let mark = tokio::spawn(ipc_startup_mark(
            ctx(Some(-1), Some("conn-rt")),
            vec![json!("renderer-mounted")],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "startupMark");
        assert_eq!(parsed["data"]["args"]["caller"]["connId"], "conn-rt");
        assert_eq!(parsed["data"]["args"]["args"], json!(["renderer-mounted"]));
        apply_answer(&port, parsed["data"]["ask"].as_u64().unwrap(), Ok("null"));
        assert_eq!(mark.await.unwrap().unwrap(), None);

        PORT.replace(None);
    }
}
