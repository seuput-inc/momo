//! A PreventSystemSleep assertion for this core's lifetime on AC. Watching the core PID also ends
//! caffeinate after a crash, when the supervisor cannot release it.

use std::{io, process::Stdio, time::Duration};

use serde_json::{Value, json};
use tokio::{
    process::{Child, Command},
    sync::oneshot,
    task::JoinHandle,
};

use super::lid::Backend;
use crate::server::Events;

pub(super) struct Mac {
    events: Events,
    running: Option<Supervisor>,
}

struct Supervisor {
    stop: oneshot::Sender<()>,
    stopped: JoinHandle<Result<(), String>>,
}

impl Mac {
    pub(super) fn new(events: Events) -> Self {
        Self {
            events,
            running: None,
        }
    }

    fn start(&mut self, mut spawn: impl FnMut() -> io::Result<Child> + Send + 'static) {
        if self.running.is_some() {
            return;
        }
        let mut child = spawn();
        let events = self.events.clone();
        let (stop, mut quit) = oneshot::channel();
        let stopped = tokio::spawn(async move {
            let mut exits = 0u64;
            loop {
                if let Ok(child) = child.as_mut() {
                    tokio::select! {
                        biased;
                        _ = &mut quit => return child.kill().await.map_err(|e| e.to_string()),
                        _ = child.wait() => {}
                    }
                }
                let delay = Duration::from_secs(30 << exits.min(4));
                exits += 1;
                events.send("keepAwake.lidLog", &json!({
                    "message": "restarted",
                    "details": {"holder": "caffeinate", "exits": exits, "inMs": delay.as_millis()}
                }));
                tokio::select! {
                    biased;
                    _ = &mut quit => return Ok(()),
                    () = tokio::time::sleep(delay) => child = spawn()
                }
            }
        });
        self.running = Some(Supervisor { stop, stopped });
    }
}

impl Backend for Mac {
    const NAME: &'static str = "caffeinate";

    async fn hold(&mut self) -> Result<Value, String> {
        self.start(|| {
            Command::new("/usr/bin/caffeinate")
                .args(["-s", "-w", &std::process::id().to_string()])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()
        });
        Ok(json!({"changed": true}))
    }

    async fn release(&mut self) -> Result<(), String> {
        if let Some(supervisor) = self.running.take() {
            let _ = supervisor.stop.send(());
            supervisor.stopped.await.map_err(|e| e.to_string())??;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc;

    #[tokio::test(start_paused = true)]
    async fn restarts_after_30s_then_60s_and_release_waits_for_the_child_to_exit() {
        let (events, _keep, mut lines) = Events::capture();
        let mut mac = Mac::new(events);
        let (pids, mut started) = mpsc::unbounded_channel();
        let mut starts = 0;
        mac.start(move || {
            starts += 1;
            let child = if starts <= 2 {
                Command::new("/usr/bin/true").spawn()?
            } else {
                Command::new("/bin/sleep")
                    .arg("100")
                    .kill_on_drop(true)
                    .spawn()?
            };
            pids.send(child.id().unwrap()).unwrap();
            Ok(child)
        });
        for (exit, seconds) in [(1, 30), (2, 60)] {
            started.recv().await.unwrap();
            let frame = lines.recv().await.unwrap();
            let header: Value = serde_json::from_slice(frame.parts().0).unwrap();
            assert_eq!(
                header["data"],
                json!({"message":"restarted", "details":{
                    "holder":"caffeinate", "exits":exit, "inMs":seconds * 1000
                }})
            );
            tokio::time::advance(Duration::from_millis(seconds * 1000 - 1)).await;
            assert!(started.try_recv().is_err());
            tokio::time::advance(Duration::from_millis(1)).await;
        }
        let pid = started.recv().await.unwrap();
        mac.start(|| panic!("duplicate hold spawned a second child"));
        mac.release().await.unwrap();
        assert!(!crate::sys::alive(pid));
        assert!(lines.try_recv().is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn release_while_a_restart_waits_cancels_it_and_backoff_caps_at_eight_minutes() {
        let (events, _keep, mut lines) = Events::capture();
        let mut mac = Mac::new(events);
        let mut starts = 0;
        mac.start(move || {
            starts += 1;
            assert!(starts <= 6);
            Err(io::ErrorKind::NotFound.into())
        });
        for seconds in [30, 60, 120, 240, 480, 480] {
            let frame = lines.recv().await.unwrap();
            let header: Value = serde_json::from_slice(frame.parts().0).unwrap();
            assert_eq!(header["data"]["details"]["inMs"], seconds * 1000);
        }
        mac.release().await.unwrap();
        tokio::time::advance(Duration::from_secs(480)).await;
        assert!(lines.try_recv().is_err());
    }
}
