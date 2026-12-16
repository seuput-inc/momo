use super::{Backend, Inputs, run};
use crate::relock::Relock;
use crate::server::Events;
use futures_util::FutureExt;
use serde_json::{Value, json};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use tokio::sync::{mpsc, oneshot, watch};

#[derive(Default)]
struct Fake {
    calls: Arc<Mutex<Vec<&'static str>>>,
    no_battery: bool,
    failed_recoveries: usize,
    probe_hangs: bool,
    failed_holds: usize,
    failed_releases: usize,
    hold_gate: Option<oneshot::Receiver<()>>,
}

impl Backend for Fake {
    const NAME: &'static str = "fake";

    async fn recover(&mut self) -> Result<Option<Value>, String> {
        self.calls.relock().push("recover");
        if self.failed_recoveries > 0 {
            self.failed_recoveries -= 1;
            return Err("recovery failed".into());
        }
        Ok(Some(json!({"restored": true})))
    }

    async fn laptop(&self) -> Result<bool, String> {
        self.calls.relock().push("battery");
        if self.probe_hangs {
            std::future::pending::<()>().await;
        }
        Ok(!self.no_battery)
    }

    async fn hold(&mut self) -> Result<Value, String> {
        self.calls.relock().push("hold");
        if let Some(gate) = self.hold_gate.take() {
            gate.await.unwrap();
        }
        if self.failed_holds > 0 {
            self.failed_holds -= 1;
            return Err("hold failed".into());
        }
        Ok(json!({"changed": true}))
    }

    async fn release(&mut self) -> Result<(), String> {
        self.calls.relock().push("release");
        if self.failed_releases > 0 {
            self.failed_releases -= 1;
            return Err("release failed".into());
        }
        Ok(())
    }
}

struct Rig {
    inputs: watch::Sender<Inputs>,
    worker: Pin<Box<dyn Future<Output = Result<(), String>>>>,
    calls: Arc<Mutex<Vec<&'static str>>>,
    logs: mpsc::UnboundedReceiver<crate::wire::Frame>,
    /// Every `keepAwake.lidState` the worker sent, in order.
    states: Vec<bool>,
    _output: mpsc::UnboundedSender<crate::wire::Frame>,
}

fn inputs(work: bool, on_ac: bool, reason: &'static str) -> Inputs {
    Inputs {
        work,
        on_ac,
        reason,
    }
}

/// The next `keepAwake.lidLog` line, if any; the `keepAwake.lidState` events before it go to `states`.
fn next_line(
    logs: &mut mpsc::UnboundedReceiver<crate::wire::Frame>,
    states: &mut Vec<bool>,
) -> Option<Value> {
    while let Ok(frame) = logs.try_recv() {
        let (head, _) = frame.parts();
        let event: Value = serde_json::from_slice(head).unwrap();
        if event["event"] == "keepAwake.lidState" {
            states.push(event["data"]["held"].as_bool().unwrap());
            continue;
        }
        assert_eq!(event["event"], "keepAwake.lidLog");
        return Some(event["data"].clone());
    }
    None
}

fn line(
    logs: &mut mpsc::UnboundedReceiver<crate::wire::Frame>,
    states: &mut Vec<bool>,
    message: &str,
) -> Value {
    let line = next_line(logs, states).expect("expected a lid change");
    assert_eq!(line["message"], message);
    assert_eq!(line["details"]["backend"], "fake");
    line["details"].clone()
}

impl Rig {
    fn new(backend: Fake, initial: Inputs) -> Self {
        let (inputs, receiver) = watch::channel(initial);
        let (events, output, logs) = Events::capture();
        let calls = backend.calls.clone();
        Self {
            inputs,
            worker: Box::pin(run(backend, events, receiver)),
            calls,
            logs,
            states: Vec::new(),
            _output: output,
        }
    }

    // Drive the worker to its next await. The only operations that can block in this rig are
    // a change of inputs or the gate a race test installed inside hold().
    fn poll(&mut self) {
        assert_eq!(self.worker.as_mut().now_or_never(), None);
    }

    fn update(&mut self, work: bool, on_ac: bool, reason: &'static str) {
        self.inputs.send_replace(inputs(work, on_ac, reason));
        self.poll();
    }

    fn next_line(&mut self) -> Option<Value> {
        next_line(&mut self.logs, &mut self.states)
    }

    fn line(&mut self, message: &str) -> Value {
        line(&mut self.logs, &mut self.states, message)
    }
}

#[tokio::test]
async fn recovers_first_and_only_holds_while_work_and_ac_overlap() {
    let mut rig = Rig::new(Fake::default(), inputs(true, false, "work"));
    rig.poll();
    assert_eq!(rig.line("recovered")["restored"], true);
    assert_eq!(*rig.calls.relock(), ["recover"]);

    rig.update(true, true, "charging");
    assert_eq!(rig.line("held")["reason"], "charging");
    rig.update(true, false, "on-battery");
    assert_eq!(rig.line("released")["reason"], "on-battery");
    rig.update(false, true, "charging");
    rig.update(true, true, "work");
    assert_eq!(rig.line("held")["reason"], "work");
    rig.update(false, true, "work-ended");
    assert_eq!(rig.line("released")["reason"], "work-ended");
    assert_eq!(
        *rig.calls.relock(),
        ["recover", "battery", "hold", "release", "hold", "release"]
    );
    // The status bar hears each confirmed hold and release once; the quit's release adds nothing to a lid let go.
    assert_eq!(rig.states, [true, false, true, false]);
    drop(rig.inputs);
    rig.worker.await.unwrap();
    assert!(next_line(&mut rig.logs, &mut rig.states).is_none());
    assert_eq!(rig.states, [true, false, true, false]);
}

#[tokio::test]
async fn a_failed_command_or_the_quit_never_leaves_the_lid_reading_held() {
    let mut rig = Rig::new(
        Fake {
            failed_releases: 1,
            ..Fake::default()
        },
        inputs(true, true, "work"),
    );
    rig.poll();
    rig.line("recovered");
    rig.line("held");
    // The release failed: the OS may still hold part of it, so nothing is promised either way.
    rig.update(false, true, "work-ended");
    assert_eq!(rig.line("failed")["step"], "release");
    rig.update(true, true, "work");
    assert_eq!(rig.line("held")["reason"], "work");
    assert_eq!(rig.states, [true, false, true]);
    // A quit while held tells the release once it is done.
    drop(rig.inputs);
    rig.worker.await.unwrap();
    assert_eq!(
        line(&mut rig.logs, &mut rig.states, "released")["reason"],
        "quit"
    );
    assert_eq!(rig.states, [true, false, true, false]);
}

#[tokio::test]
async fn a_desktop_is_skipped_once_across_work_and_ac_changes() {
    let mut rig = Rig::new(
        Fake {
            no_battery: true,
            ..Fake::default()
        },
        inputs(true, true, "work"),
    );
    rig.poll();
    rig.line("recovered");
    assert_eq!(rig.line("skipped")["reason"], "no battery");
    rig.update(false, true, "work-ended");
    rig.update(true, true, "work");
    rig.update(true, false, "on-battery");
    rig.update(true, true, "charging");
    assert!(rig.next_line().is_none());
    assert!(rig.states.is_empty());
    assert_eq!(*rig.calls.relock(), ["recover", "battery"]);
}

#[tokio::test]
async fn failed_steps_retry_on_the_next_input_and_quit_cleans_up_partial_holds() {
    let mut rig = Rig::new(
        Fake {
            failed_holds: 1,
            failed_releases: 1,
            ..Fake::default()
        },
        inputs(true, true, "work"),
    );
    rig.poll();
    rig.line("recovered");
    assert_eq!(rig.line("failed")["step"], "hold");
    rig.poll();
    assert_eq!(*rig.calls.relock(), ["recover", "battery", "hold"]);
    // Stopping retries the failed hold's cleanup; if that too fails, new work must reapply.
    rig.update(false, true, "work-ended");
    assert_eq!(rig.line("failed")["step"], "release");
    rig.update(true, true, "work");
    assert_eq!(rig.line("held")["changed"], true);
    rig.update(false, false, "on-battery");
    assert_eq!(rig.line("released")["reason"], "on-battery");

    let mut partial = Rig::new(
        Fake {
            failed_holds: 1,
            ..Fake::default()
        },
        inputs(true, true, "work"),
    );
    partial.poll();
    drop(partial.inputs);
    partial.worker.await.unwrap();
    assert_eq!(
        *partial.calls.relock(),
        ["recover", "battery", "hold", "release"]
    );
}

#[tokio::test]
async fn battery_arriving_during_a_hold_releases_it_as_soon_as_it_lands() {
    let (finish, gate) = oneshot::channel();
    let mut rig = Rig::new(
        Fake {
            hold_gate: Some(gate),
            ..Fake::default()
        },
        inputs(true, true, "work"),
    );
    rig.poll();
    rig.update(true, false, "on-battery");
    assert_eq!(*rig.calls.relock(), ["recover", "battery", "hold"]);
    finish.send(()).unwrap();
    rig.poll();
    assert_eq!(
        *rig.calls.relock(),
        ["recover", "battery", "hold", "release"]
    );
}

#[tokio::test]
async fn quit_joins_the_in_flight_hold_then_releases_it() {
    let (finish, gate) = oneshot::channel();
    let mut rig = Rig::new(
        Fake {
            hold_gate: Some(gate),
            ..Fake::default()
        },
        inputs(true, true, "work"),
    );
    rig.poll();
    drop(rig.inputs);
    assert_eq!(rig.worker.as_mut().now_or_never(), None);
    assert_eq!(*rig.calls.relock(), ["recover", "battery", "hold"]);
    finish.send(()).unwrap();
    rig.worker.await.unwrap();
    assert_eq!(
        *rig.calls.relock(),
        ["recover", "battery", "hold", "release"]
    );
}

#[tokio::test]
async fn failed_recovery_defers_all_holds_until_the_previous_value_is_safe() {
    let mut rig = Rig::new(
        Fake {
            failed_recoveries: 1,
            ..Fake::default()
        },
        inputs(true, true, "work"),
    );
    rig.poll();
    assert_eq!(rig.line("failed")["step"], "recover");
    assert_eq!(*rig.calls.relock(), ["recover"]);
    rig.update(true, false, "on-battery");
    assert_eq!(rig.line("recovered")["restored"], true);
    rig.update(true, true, "charging");
    assert_eq!(rig.line("held")["reason"], "charging");
    assert_eq!(
        *rig.calls.relock(),
        ["recover", "recover", "battery", "hold"]
    );
}

#[tokio::test]
async fn quit_can_finish_during_the_read_only_battery_query() {
    let mut rig = Rig::new(
        Fake {
            probe_hangs: true,
            ..Fake::default()
        },
        inputs(true, true, "work"),
    );
    rig.poll();
    assert_eq!(*rig.calls.relock(), ["recover", "battery"]);
    drop(rig.inputs);
    assert_eq!(rig.worker.now_or_never(), Some(Ok(())));
    assert_eq!(*rig.calls.relock(), ["recover", "battery", "release"]);
}

#[tokio::test]
async fn only_the_owners_last_held_policy_releases_the_lid() {
    use super::super::{Policy, State};
    use super::{Lid, work_changed};
    let (owner, _main, _) = Events::capture();
    let (other, _peer, _) = Events::capture();
    let (changes, mut input) = watch::channel(inputs(false, true, "work"));
    let mut state = State {
        lid: Some(Lid {
            owner: owner.clone(),
            inputs: changes,
            worker: tokio::spawn(async { Ok(()) }),
        }),
        ..State::default()
    };
    for (id, events) in [(1, other), (2, owner.clone()), (3, owner)] {
        state.policies.insert(
            id,
            Policy {
                events,
                release: std::time::Duration::ZERO,
                held: true,
                timer: None,
            },
        );
        work_changed(&state);
        assert_eq!(input.has_changed().unwrap(), id == 2);
        assert_eq!(input.borrow_and_update().work, id >= 2);
    }
    state.policies.remove(&2);
    work_changed(&state);
    assert!(!input.has_changed().unwrap());
    state.policies.remove(&3);
    work_changed(&state);
    assert!(!input.borrow().work);
    assert_eq!(input.borrow().reason, "work-ended");
}
