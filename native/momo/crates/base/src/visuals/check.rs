//! The Preview check after a `gui_visualize` open reveals a version (the core's `ipc::preview::Visualize`): whether the tab's
//! judge is there, a picture of the page showing that version, and the judge's word on it, each within its share of one
//! deadline. The PNG stays with the asker between capture and judge.
use serde_json::Value;
use tokio::time::{Duration, Instant, timeout_at};

use crate::server::Fault;

const PROBE_MS: u64 = 1500;
// A busy foreground window has taken over 2 s to open. Keep the last second for the judge.
const JUDGE_RESERVE_MS: u64 = 1000;
const UNCHECKED: Option<&str> = Some("unchecked");

/// What the check asks: the tab's judge (`probe`, `judge`) and the page's picture (`capture`), each by an epoch
/// millisecond it should be done by.
pub trait CheckAsks: Sync {
    fn probe(&self, until: u64) -> impl Future<Output = Result<bool, Fault>> + Send;
    fn capture(&self, until: u64) -> impl Future<Output = Result<bool, Fault>> + Send;
    /// `{judged, problem}` of the picture `capture` took.
    fn judge(&self) -> impl Future<Output = Result<Value, Fault>> + Send;
}

/// The check that started at `started_at` and ends by `deadline` (epoch milliseconds; `now` is the wall clock as it
/// starts): `blank` or `error` as the judge saw the page, `unchecked` when a judge was there but the page went unjudged,
/// None when nothing was seen wrong or no judge answered in time. `may_capture`: the version is a page or picture
/// (an address is not captured).
pub async fn run(
    asks: &impl CheckAsks,
    started_at: u64,
    deadline: u64,
    may_capture: bool,
    now: u64,
) -> Option<&'static str> {
    let start = Instant::now();
    let probe_until = started_at.saturating_add(PROBE_MS).min(deadline);
    if now >= probe_until {
        return None;
    }
    let probe = start + Duration::from_millis(probe_until - now);
    let available = timeout_at(probe, asks.probe(probe_until)).await;
    if !matches!(available, Ok(Ok(true))) || Instant::now() >= probe {
        return None;
    }
    let end = start + Duration::from_millis(deadline.saturating_sub(now));
    if !may_capture
        || end.saturating_duration_since(Instant::now()) <= Duration::from_millis(JUDGE_RESERVE_MS)
    {
        return UNCHECKED;
    }
    let capture_until = deadline.saturating_sub(JUDGE_RESERVE_MS);
    // A capture already settling can use part of the reserve. Only the overall deadline is hard.
    let captured = timeout_at(end, asks.capture(capture_until)).await;
    if !matches!(captured, Ok(Ok(true))) || Instant::now() >= end {
        return UNCHECKED;
    }
    let result = timeout_at(end, asks.judge()).await;
    match result {
        Ok(Ok(data)) if Instant::now() < end && data["judged"] == true => {
            match data["problem"].as_str() {
                Some("blank") => Some("blank"),
                Some("error") => Some("error"),
                _ => None,
            }
        }
        _ => UNCHECKED,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::{Port, apply_answer};
    use crate::server::Events;
    use crate::wire::Frame;
    use tokio::sync::mpsc::UnboundedReceiver;
    use tokio::time::advance;

    /// The check's asks on a port, so each answer comes when the test gives it.
    struct Asks<'a>(&'a Port<()>);

    impl CheckAsks for Asks<'_> {
        async fn probe(&self, until: u64) -> Result<bool, Fault> {
            Ok(self.0.ask("probe", &until).await?)
        }
        async fn capture(&self, until: u64) -> Result<bool, Fault> {
            Ok(self.0.ask("capture", &until).await?)
        }
        async fn judge(&self) -> Result<Value, Fault> {
            Ok(self.0.ask("judge", &()).await?)
        }
    }

    // All times are relative to the instant the tool revealed the page.
    struct Opened {
        port: u64,
    }

    impl Opened {
        async fn run(&self, port: &Port<()>, now: u64) -> Option<&'static str> {
            run(&Asks(port), 0, 4000, true, now).await
        }
    }

    fn opened(port: u64) -> Opened {
        Opened { port }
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
