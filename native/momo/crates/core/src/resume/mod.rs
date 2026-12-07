//! Turn resume and the connectivity monitor (were `src/main/turn-resume.ts`, `turn-resume-ends.ts` and
//! `connectivity.ts`; unit 9f): hub instances of kinds `resume` and `connectivity`. Main's classes of the same names
//! stay as their clients (`src/main/turn-resume.ts`, `src/main/connectivity.ts`); every collaborator they were given is
//! asked from here, and the rules and their state live only here.

use std::rc::Rc;

use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Value, json};

use crate::hub::{self, Kind, Out, Outcome};
use crate::ipc::{Handled, IpcContext};
use crate::server::{Fault, Registry};

mod connectivity;
mod ends;
mod facts;
mod jsre;
mod machine;
mod probe;
mod text;
pub(crate) use text::{is_billing_cap, is_limit_error, retry_after_ms};
mod util;

use facts::{Fact, MarkerData};
use machine::{Env, Inst};

pub fn register(registry: &mut Registry) {
    registry.add("resume.probe", |call| Box::pin(probe::probe(call)));
}

pub const RESUME_KIND: Kind = Kind {
    name: "resume",
    open: open_resume,
    call: call_resume,
    close: machine::close,
};

pub const CONNECTIVITY_KIND: Kind = Kind {
    name: "connectivity",
    open: connectivity::open,
    call: connectivity::call,
    close: connectivity::close,
};

fn open_resume(id: u64, opts: &RawValue, out: Out) -> Result<(), Fault> {
    machine::open(id, opts, out)
}

#[derive(Deserialize)]
struct SyncParams {
    env: Env,
}

#[derive(Deserialize)]
struct FlushParams {
    env: Env,
}

#[derive(Deserialize)]
struct TabParams {
    tab: String,
    #[serde(default)]
    enabled: bool,
}

#[derive(Deserialize)]
struct CutParams {
    tab: String,
    env: Env,
}

#[derive(Deserialize)]
struct TimerParams {
    timer: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StatusParams {
    listener: u64,
    status: String,
    #[serde(default)]
    session_held: bool,
}

#[derive(Deserialize)]
struct MessageParams {
    message: Option<String>,
}

#[derive(Deserialize)]
struct DeriveParams {
    facts: Vec<Fact>,
    previous: Vec<MarkerData>,
    now: f64,
    limited: Vec<String>,
}

#[derive(Deserialize)]
struct MarkerParams {
    marker: MarkerData,
}

/// The pure rules, answered without an instance's state (main calls them from tests and from code that cannot wait for a
/// continuation): `deriveMarkers`, `launchAction`, the text classifiers.
fn pure(method: &str, params: &RawValue) -> Option<Outcome> {
    Some(match method {
        "deriveMarkers" => match hub::params::<DeriveParams>(params) {
            Ok(p) => Outcome::ok(&facts::derive_markers(
                &p.facts,
                &p.previous,
                p.now,
                &p.limited.into_iter().collect(),
            )),
            Err(fault) => Outcome::Now(Err(fault)),
        },
        "launchAction" => match hub::params::<MarkerParams>(params) {
            Ok(p) => Outcome::ok(&facts::launch_action(&p.marker)),
            Err(fault) => Outcome::Now(Err(fault)),
        },
        "isNetworkError" => message(params, |m| json!(text::is_network_error(m))),
        "isTransientError" => message(params, |m| json!(text::is_transient_error(m))),
        "connectFailureHost" => message(params, |m| json!(text::connect_failure_host(m))),
        _ => return None,
    })
}

fn message(params: &RawValue, answer: impl Fn(Option<&str>) -> Value) -> Outcome {
    match hub::params::<MessageParams>(params) {
        Ok(p) => Outcome::ok(&answer(p.message.as_deref())),
        Err(fault) => Outcome::Now(Err(fault)),
    }
}

fn call_resume(id: u64, method: &str, params: &RawValue) -> Outcome {
    if let Some(answer) = pure(method, params) {
        return answer;
    }
    let Some(inst) = machine::instance(id) else {
        return Outcome::fault("no_instance", format!("No turn resume {id}"));
    };
    macro_rules! parsed {
        ($ty:ty) => {
            match hub::params::<$ty>(params) {
                Ok(p) => p,
                Err(fault) => return Outcome::Now(Err(fault)),
            }
        };
    }
    match method {
        "sync" => {
            inst.sync(parsed!(SyncParams).env);
            Outcome::done()
        }
        "flush" => Outcome::ok(&inst.flush(parsed!(FlushParams).env)),
        "timer" => {
            inst.on_timer(parsed!(TimerParams).timer);
            Outcome::done()
        }
        "relaunchContinuation" => {
            let p = parsed!(TabParams);
            Outcome::ok(&inst.relaunch_continuation(&p.tab, p.enabled))
        }
        "status" => {
            let p = parsed!(StatusParams);
            later(inst, move |inst| async move {
                inst.on_status(p.listener, &p.status, p.session_held)
                    .await?;
                Ok(Value::Null)
            })
        }
        "launch" => later(inst, |inst| async move {
            inst.launch().await?;
            Ok(Value::Null)
        }),
        "cancelWait" => {
            let p = parsed!(TabParams);
            later(inst, move |inst| async move {
                inst.cancel_wait(&p.tab).await?;
                Ok(Value::Null)
            })
        }
        "continueCut" => {
            let p = parsed!(CutParams);
            inst.continue_cut(&p.tab, p.env);
            Outcome::done()
        }
        "dismissCut" => {
            let p = parsed!(CutParams);
            inst.dismiss_cut(&p.tab, p.env);
            Outcome::done()
        }
        "stopResumed" => {
            let p = parsed!(TabParams);
            later(inst, move |inst| async move {
                let token = inst.stop_resumed(&p.tab).await?;
                Ok(json!(token))
            })
        }
        other => Outcome::fault("no_method", other.to_owned()),
    }
}

fn later<F, Fut>(inst: Rc<Inst>, work: F) -> Outcome
where
    F: FnOnce(Rc<Inst>) -> Fut,
    Fut: Future<Output = Result<Value, Fault>> + 'static,
{
    Outcome::Later(Box::pin(work(inst)))
}

/// Direct core IPC `resume:stop`: ignores non-string args, otherwise stops the resumed turn on the active hub instance.
pub(crate) fn ipc_stop(_ctx: IpcContext, args: Vec<Value>) -> Handled {
    ipc_tab_op(args, |inst, tab| async move {
        inst.stop_resumed_direct(&tab).await
    })
}

/// Direct core IPC `resume:cancel-wait`: ignores non-string args, otherwise cancels the wait on the active hub instance.
pub(crate) fn ipc_cancel_wait(_ctx: IpcContext, args: Vec<Value>) -> Handled {
    ipc_tab_op(args, |inst, tab| async move {
        inst.cancel_wait_direct(&tab).await
    })
}

/// Direct core IPC `resume:continue`: ignores non-string args, otherwise continues the cut-off turn on the active hub instance.
pub(crate) fn ipc_continue(_ctx: IpcContext, args: Vec<Value>) -> Handled {
    ipc_tab_op(args, |inst, tab| async move {
        inst.continue_cut_direct(&tab).await
    })
}

/// Direct core IPC `resume:dismiss`: ignores non-string args, otherwise dismisses the cut-off turn on the active hub instance.
pub(crate) fn ipc_dismiss(_ctx: IpcContext, args: Vec<Value>) -> Handled {
    ipc_tab_op(args, |inst, tab| async move {
        inst.dismiss_cut_direct(&tab).await
    })
}

fn ipc_tab_op<F, Fut>(args: Vec<Value>, op: F) -> Handled
where
    F: FnOnce(Rc<Inst>, String) -> Fut + Send + 'static,
    Fut: Future<Output = Result<(), Fault>> + 'static,
{
    Box::pin(async move {
        let Some(tab_id) = args.first().and_then(Value::as_str).map(str::to_owned) else {
            return Ok(None);
        };
        let (tx, rx) = tokio::sync::oneshot::channel();
        hub::post(move || {
            let Some(inst) = machine::active_instance() else {
                let _ = tx.send(Ok(()));
                return;
            };
            hub::spawn(async move {
                let _ = tx.send(op(inst, tab_id).await);
            });
        });
        rx.await
            .map_err(|_| Fault::new("internal", "The hub thread ended before answering"))??;
        Ok(None)
    })
}

/// Direct core IPC `connectivity:report`: ignores non-boolean args, otherwise reports online state to the active
/// `connectivity` hub instance.
pub(crate) fn ipc_connectivity_report(_ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let Some(online) = args.first().and_then(Value::as_bool) else {
            return Ok(None);
        };
        let (tx, rx) = tokio::sync::oneshot::channel();
        hub::post(move || {
            let Some(monitor) = connectivity::active_instance() else {
                let _ = tx.send(Ok(()));
                return;
            };
            hub::spawn(async move {
                let _ = tx.send(monitor.report_direct(online).await);
            });
        });
        rx.await
            .map_err(|_| Fault::new("internal", "The hub thread ended before answering"))??;
        Ok(None)
    })
}

#[cfg(test)]
mod ipc_tests {
    use super::*;
    use crate::ipc::Caller;

    fn ctx() -> IpcContext {
        IpcContext {
            caller: Caller {
                key: "w1".into(),
                window: Some(1),
                conn_id: None,
                device_id: None,
                schedule_reservation_id: None,
                native_window: None,
            },
            user_data: None,
        }
    }

    #[tokio::test]
    async fn ipc_resume_and_connectivity_ignore_bad_args_and_handle_absent_instance() {
        for handler in [ipc_stop, ipc_cancel_wait, ipc_continue, ipc_dismiss] {
            for args in [vec![], vec![Value::Null], vec![json!(42)], vec![json!({})]] {
                assert_eq!(handler(ctx(), args).await.unwrap(), None);
            }
            assert_eq!(handler(ctx(), vec![json!("tab-1")]).await.unwrap(), None);
        }
        for args in [
            vec![],
            vec![Value::Null],
            vec![json!("true")],
            vec![json!(1)],
        ] {
            assert_eq!(ipc_connectivity_report(ctx(), args).await.unwrap(), None);
        }
        assert_eq!(
            ipc_connectivity_report(ctx(), vec![json!(true)])
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            ipc_connectivity_report(ctx(), vec![json!(false)])
                .await
                .unwrap(),
            None
        );
    }
}
