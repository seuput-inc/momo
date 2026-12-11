//! Renderer marks reach main through the IPC port for a sample on the same monotonic clock as host marks.
//! The core admits each mark and builds its `logs.runtime` report. Main carries the checkpoint across restarts.

use std::sync::Mutex;

use momo_base::relock::Relock;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::ipc::port::IpcPort;
use crate::ipc::{Handled, IpcContext};
use crate::logs::runtime::RuntimeLine;
use crate::server::{Answer, Fault, Registry, Reply};
use tokio::sync::oneshot;

static PORT: IpcPort = IpcPort::new(
    "runtime_unavailable",
    "Runtime logging IPC service is not connected",
);

pub(super) fn register(registry: &mut Registry) {
    registry.add("logs.runtime", |call| write_log_line(call.params()));
    registry.add("runtime.startupMark", |call| {
        Box::pin(async move { startup_mark(call.params()?) })
    });
    registry.add("runtime.ipcPort", |call| PORT.open_call(call));
}

/// Take this line's place at receipt. A desktop line reads the folder in the same order on the pool's hub. Later
/// lines (including a quit) must not overtake it while that read is outstanding.
fn write_log_line(line: Result<RuntimeLine, Fault>) -> Answer {
    static LAST: Mutex<Option<oneshot::Receiver<()>>> = Mutex::new(None);
    let mut line = match line {
        Ok(line) => line,
        Err(error) => return Box::pin(async move { Err(error) }),
    };
    let (done, wait) = oneshot::channel();
    let previous = LAST.relock().replace(wait);
    let cwd = line
        .context
        .window_id
        .filter(|win| *win > 0 && line.context.cwd.is_none())
        .map(|win| crate::pool::window_cwds(vec![win]));
    Box::pin(async move {
        if let Some(previous) = previous {
            let _ = previous.await;
        }
        if let Some(cwd) = cwd {
            // A crash or a log before the pool opens still leaves the page id on its diagnostic.
            line.context.cwd = cwd
                .await
                .ok()
                .and_then(|mut folders| folders.pop().flatten());
        }
        line.write()?;
        let _ = done.send(());
        Reply::json(&())
    })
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

    #[tokio::test]
    async fn a_page_log_keeps_its_place_while_the_pool_answers() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("gui-runtime.jsonl");
        let line = |window: i64, message: &str| {
            let params = json!({
                "file": file,
                "context": {"windowId":window, "platform":"darwin", "appVersion":"1", "pid":1},
                "report": {"source":"window-error", "message": message},
            });
            write_log_line(Ok(serde_json::from_value(params).unwrap()))
        };
        let first = line(992_135_334, "desktop");
        let mut second = line(-1, "phone");
        // Force the read loop's second answer to be polled first.
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(second.as_mut().poll(&mut cx).is_pending());
        first.await.unwrap();
        second.await.unwrap();
        let text = std::fs::read_to_string(file).unwrap();
        let lines = text
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(lines[0]["message"], "desktop");
        assert_eq!(lines[0]["windowId"], 992_135_334);
        assert!(lines[0].get("cwd").is_none());
        assert_eq!(lines[1]["message"], "phone");
        assert_eq!(lines[1]["windowId"], -1);
        assert!(lines[1].get("cwd").is_none());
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
