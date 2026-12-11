//! Coordinate the check after visual.tool reveals a version. The one-shot port is bound to that
//! version and that tab's omp. The PNG stays there between capture and judge.
use crate::clock::wall_ms;
use crate::ports::Port;
use crate::server::{Registry, Reply};
use serde::Deserialize;
use serde_json::Value;
use tokio::time::{Duration, Instant, timeout_at};

const PROBE_MS: u64 = 1500;
// A busy foreground window has taken over 2 s to open. Keep the last second for the judge.
const JUDGE_RESERVE_MS: u64 = 1000;
const UNCHECKED: Option<&str> = Some("unchecked");

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Check {
    port: u64,
    started_at: u64,
    deadline: u64,
    may_capture: bool,
}

pub(super) fn register(registry: &mut Registry) {
    crate::handle!(registry, "visual.check", |call| async move {
        let check: Check = call.params()?;
        let port = Port::open(&call.events, check.port, ())?;
        let outcome = tokio::select! {
            biased;
            _ = call.scope.on_cancel() => None,
            outcome = check.run(&port, wall_ms()) => outcome,
        };
        port.close();
        Reply::json(&outcome)
    });
}

impl Check {
    async fn run(&self, port: &Port<()>, now: u64) -> Option<&'static str> {
        let start = Instant::now();
        let probe_until = self.started_at.saturating_add(PROBE_MS).min(self.deadline);
        if now >= probe_until {
            return None;
        }
        let probe = start + Duration::from_millis(probe_until - now);
        let available = timeout_at(probe, port.ask::<bool, _>("probe", &probe_until)).await;
        if !matches!(available, Ok(Ok(true))) || Instant::now() >= probe {
            return None;
        }
        let deadline = start + Duration::from_millis(self.deadline - now);
        if !self.may_capture || deadline - Instant::now() <= Duration::from_millis(JUDGE_RESERVE_MS)
        {
            return UNCHECKED;
        }
        let capture_until = self.deadline.saturating_sub(JUDGE_RESERVE_MS);
        // A capture already settling can use part of the reserve. Only the overall deadline is hard.
        let captured = timeout_at(deadline, port.ask::<bool, _>("capture", &capture_until)).await;
        if !matches!(captured, Ok(Ok(true))) || Instant::now() >= deadline {
            return UNCHECKED;
        }
        let result = timeout_at(deadline, port.ask::<Value, _>("judge", &())).await;
        match result {
            Ok(Ok(data)) if Instant::now() < deadline && data["judged"] == true => {
                match data["problem"].as_str() {
                    Some("blank") => Some("blank"),
                    Some("error") => Some("error"),
                    _ => None,
                }
            }
            _ => UNCHECKED,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::apply_answer;
    use crate::server::Events;
    use crate::wire::Frame;
    use tokio::sync::mpsc::UnboundedReceiver;
    use tokio::time::advance;

    // All times are relative to the instant the tool revealed the page.
    fn opened(port: u64) -> Check {
        Check {
            port,
            started_at: 0,
            deadline: 4000,
            may_capture: true,
        }
    }

    async fn asked(frames: &mut UnboundedReceiver<Frame>, method: &str) -> (u64, Value) {
        let frame = frames.recv().await.expect("port ask");
        let (head, bin) = frame.parts();
        assert!(bin.is_none());
        let event = serde_json::from_slice::<Value>(head).unwrap();
        let data = &event["data"];
        assert_eq!(data["method"], method);
        (data["ask"].as_u64().unwrap(), data["args"].clone())
    }

    #[tokio::test(start_paused = true)]
    async fn late_probe_never_starts_a_capture() {
        let check = opened(89701);
        let (events, _tx, mut frames) = Events::capture();
        let port = Port::open(&events, check.port, ()).unwrap();
        // Startup and transport consumed the first 300 ms.
        let (outcome, ()) = tokio::join!(check.run(&port, 300), async {
            let (ask, until) = asked(&mut frames, "probe").await;
            assert_eq!(until, 1500);
            advance(Duration::from_millis(1200)).await;
            apply_answer(&port, ask, Ok("true"));
        });
        assert_eq!(outcome, None);
        assert!(frames.try_recv().is_err());
        port.close();
    }

    #[tokio::test(start_paused = true)]
    async fn a_slow_probe_and_a_late_page_can_still_be_judged() {
        let check = opened(89702);
        let (events, _tx, mut frames) = Events::capture();
        let port = Port::open(&events, check.port, ()).unwrap();
        let (outcome, ()) = tokio::join!(check.run(&port, 0), async {
            let (probe, _) = asked(&mut frames, "probe").await;
            advance(Duration::from_millis(1200)).await;
            apply_answer(&port, probe, Ok("true"));
            let (capture, until) = asked(&mut frames, "capture").await;
            assert_eq!(until, 3000);
            advance(Duration::from_millis(1200)).await;
            apply_answer(&port, capture, Ok("true"));
            let (judge, _) = asked(&mut frames, "judge").await;
            advance(Duration::from_millis(1500)).await;
            apply_answer(&port, judge, Ok(r#"{"judged":true,"problem":"blank"}"#));
        });
        assert_eq!(outcome, Some("blank"));
        port.close();
    }

    #[tokio::test(start_paused = true)]
    async fn a_hung_capture_or_judge_ends_at_the_total_bound_and_its_late_answer_is_dropped() {
        for hung in ["capture", "judge"] {
            let check = opened(89703);
            let (events, _tx, mut frames) = Events::capture();
            let port = Port::open(&events, check.port, ()).unwrap();
            let start = Instant::now();
            let (outcome, late) = tokio::join!(check.run(&port, 0), async {
                let (probe, _) = asked(&mut frames, "probe").await;
                apply_answer(&port, probe, Ok("true"));
                let (capture, _) = asked(&mut frames, "capture").await;
                if hung == "capture" {
                    return capture;
                }
                apply_answer(&port, capture, Ok("true"));
                asked(&mut frames, "judge").await.0
            });
            assert_eq!(outcome, UNCHECKED);
            assert_eq!(Instant::now() - start, Duration::from_secs(4));
            apply_answer(
                &port,
                late,
                Ok(if hung == "capture" {
                    "true"
                } else {
                    r#"{"judged":true,"problem":"error"}"#
                }),
            );
            assert!(frames.try_recv().is_err());
            port.close();
        }
    }
}
