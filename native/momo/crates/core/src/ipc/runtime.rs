//! Launch timing marks and the runtime log's writes.
//!
//! Main's own marks (`src/main/startup-timing.ts`) ask `runtime.startupMark` with their checkpoint and clock. A page's
//! mark (`runtime:startup-mark`, B3-37) never reaches main: the core admits it and asks the shell's port twice. First,
//! `runtime.startupMark {mark}` claims the mark for this launch of main and reads main's clock. The shell keeps both
//! across core restarts, as main's checkpoint did, and a claimed mark is not claimed again. Then, after the core has
//! built the report and phase as for main's marks, `runtime.startupStep {phase, step, report}` moves the shell's hang
//! watchdog and writes the line with main's context (`tauri-shell/src/watchdog/startup.rs`).

use std::sync::Mutex;

use momo_base::relock::Relock;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::ipc::{Handled, IpcContext, shell_request};
use crate::logs::runtime::RuntimeLine;
use crate::server::{Answer, Fault, Registry, Reply};
use tokio::sync::oneshot;

pub(super) fn register(registry: &mut Registry) {
    registry.add("logs.runtime", |call| write_log_line(call.params()));
    registry.add("runtime.startupMark", |call| {
        Box::pin(async move { startup_mark(call.params()?) })
    });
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

fn startup_mark(sample: Mark) -> Result<Reply, Fault> {
    Reply::json(&mark_report(sample))
}

/// The checkpoint with the mark, its watchdog phase and its `logs.runtime` report; null for a mark already written.
fn mark_report(mut sample: Mark) -> Value {
    if sample.written.contains(&sample.mark) {
        return Value::Null;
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
    json!({
        "written": sample.written, "phase": phase,
        "report": {"source": "startup-timing", "message": sample.mark, "details": sample.details}
    })
}

/// The shell's answer to `runtime.startupMark`: main's clock when the mark was claimed, or null when this launch of
/// main already wrote it.
#[derive(Deserialize)]
struct Claimed {
    elapsed: f64,
}

pub(super) fn ipc_startup_mark(_ctx: IpcContext, args: Vec<Value>) -> Handled {
    let mark = args
        .first()
        .and_then(Value::as_str)
        .filter(|name| RENDERER_STARTUP_MARKS.contains(name))
        .map(str::to_owned);
    Box::pin(async move {
        if let Some(mark) = mark {
            write_mark(mark).await?;
        }
        Ok(None)
    })
}

/// A launch milestone the core itself reaches (`omp-ready`). Timing only: a shell that is gone changes nothing.
pub(crate) async fn mark(name: &str) {
    if let Err(error) = write_mark(name.to_owned()).await {
        eprintln!("momo-core: startup mark {name}: {}", error.message);
    }
}

/// Write `mark` on the shell's launch clock, unless this launch already did.
async fn write_mark(mark: String) -> Result<(), Fault> {
    let claimed: Option<Claimed> =
        shell_request("runtime.startupMark", &json!({ "mark": mark })).await?;
    let Some(Claimed { elapsed }) = claimed else {
        return Ok(());
    };
    let built = mark_report(Mark {
        written: Vec::new(),
        mark: mark.clone(),
        elapsed,
        details: Map::new(),
    });
    shell_request::<Value>(
        "runtime.startupStep",
        &json!({ "phase": built["phase"], "step": mark, "report": built["report"] }),
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::ipc::Caller;
    use crate::ports::apply_answer;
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
    async fn a_page_mark_is_claimed_on_the_shells_clock_and_stepped_there() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        crate::ipc::windows::SHELL.send_replace(None);

        // Only the renderer's marks are admitted; nothing is asked for the rest.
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
        // An admitted mark with no shell fails at once.
        let fault = ipc_startup_mark(ctx(Some(1), None), vec![json!("renderer-mounted")])
            .await
            .unwrap_err();
        assert_eq!(fault.code, "shell_unavailable");

        let (shell, _out, mut frames) = Events::capture();
        crate::ipc::windows::attach(&shell).unwrap();
        let port = crate::ipc::windows::SHELL.borrow().clone().unwrap();
        let mut next_ask = async |method: &str| {
            let frame = frames.recv().await.unwrap();
            let request: Value = serde_json::from_slice(frame.parts().0).unwrap();
            assert_eq!(request["event"], "port");
            assert_eq!(request["data"]["method"], method);
            (
                request["data"]["ask"].as_u64().unwrap(),
                request["data"]["args"].clone(),
            )
        };

        // A paired page's mark is the same claim as a window's.
        let mark = tokio::spawn(ipc_startup_mark(
            ctx(Some(-1), Some("conn-rt")),
            vec![json!("first-run-check")],
        ));
        let (ask, args) = next_ask("runtime.startupMark").await;
        assert_eq!(args, json!({"mark": "first-run-check"}));
        apply_answer(&port, ask, Ok(r#"{"elapsed": 41.6}"#));
        let (ask, args) = next_ask("runtime.startupStep").await;
        assert_eq!(
            args,
            json!({"phase": "running", "step": "first-run-check", "report": {
                "source": "startup-timing", "message": "first-run-check", "details": {"sinceLaunchMs": 42}
            }})
        );
        apply_answer(&port, ask, Ok("null"));
        assert_eq!(mark.await.unwrap().unwrap(), None);

        // A mark this launch already wrote: the shell answers null and nothing more is asked.
        let again = tokio::spawn(ipc_startup_mark(
            ctx(Some(1), None),
            vec![json!("renderer-mounted")],
        ));
        let (ask, _) = next_ask("runtime.startupMark").await;
        apply_answer(&port, ask, Ok("null"));
        assert_eq!(again.await.unwrap().unwrap(), None);
        assert!(frames.try_recv().is_err());

        crate::ipc::windows::SHELL.send_replace(None);
    }
}
