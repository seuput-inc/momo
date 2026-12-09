//! The core's clock for timers that tests drive (native-rust ledger R5): computer sharing's reconnect backoff, its
//! tailnet poll and scan, the host's slow-rebind line and keep-awake's quiet period. It is the wall clock and tokio's
//! timers, unless a test turned it manual (`clock.manual`): then `now_ms` is the test's time and a `sleep` ends only
//! when `clock.advance` moves past it, in due order, so a vitest that fakes main's timers moves the core's with them
//! (`src/main/core/test-clock.ts`). A sleep begun before the switch keeps running on real time; `clock.real` ends every
//! manual sleep at once. The link's ping and dead timers are not on it (R2: those tests run on real time).

use crate::handle;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use tokio::sync::oneshot;
use tokio::task::AbortHandle;

use crate::server::{Call, Fault, Registry, Reply};

/// What a due timer does: wake a `sleep`, or run an `after` callback (in the advancing task, before it returns).
enum Fire {
    Wake(oneshot::Sender<()>),
    Call(Box<dyn FnOnce() + Send>, Arc<AtomicBool>),
}

#[derive(Default)]
struct Manual {
    now: u64,
    seq: u64,
    timers: BTreeMap<(u64, u64), Fire>,
}

static MANUAL: LazyLock<Mutex<Option<Manual>>> = LazyLock::new(Mutex::default);

fn manual() -> MutexGuard<'static, Option<Manual>> {
    MANUAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Holds the clock: whatever reads, sets or arms it waits until the guard drops.
#[cfg(any(test, feature = "test-support"))]
pub fn hold() -> impl Sized {
    manual()
}

/// Milliseconds since the epoch, as `Date.now()` reads them.
pub fn now_ms() -> u64 {
    if let Some(clock) = manual().as_ref() {
        return clock.now;
    }
    wall_ms()
}

/// Milliseconds since the epoch on the system's clock, which a manual clock never moves.
pub fn wall_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

/// Waits `duration` on this clock.
pub async fn sleep(duration: Duration) {
    let due = {
        let mut guard = manual();
        guard.as_mut().map(|clock| {
            let (fire, fired) = oneshot::channel();
            clock.seq += 1;
            let at = clock.now.saturating_add(duration.as_millis() as u64);
            clock.timers.insert((at, clock.seq), Fire::Wake(fire));
            fired
        })
    };
    match due {
        // A dropped timer (the clock went back to real) ends the wait as its firing would.
        Some(fired) => {
            let _ = fired.await;
        }
        None => tokio::time::sleep(duration).await,
    }
}

/// A callback `after` set up; `cancel` keeps it from running.
pub struct Timer {
    cancelled: Arc<AtomicBool>,
    task: Option<AbortHandle>,
}

impl Timer {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

/// Runs `call` once `duration` passed on this clock. On a manual clock it runs inside `advance`, so what it does (a
/// state it tells main) is done before the advance answers, as a fake timer's callback runs inside
/// `advanceTimersByTime`.
pub fn after(duration: Duration, call: impl FnOnce() + Send + 'static) -> Timer {
    let cancelled = Arc::new(AtomicBool::new(false));
    let mut guard = manual();
    if let Some(clock) = guard.as_mut() {
        clock.seq += 1;
        let at = clock.now.saturating_add(duration.as_millis() as u64);
        clock.timers.insert(
            (at, clock.seq),
            Fire::Call(Box::new(call), Arc::clone(&cancelled)),
        );
        return Timer {
            cancelled,
            task: None,
        };
    }
    drop(guard);
    let flag = Arc::clone(&cancelled);
    let task = tokio::spawn(async move {
        tokio::time::sleep(duration).await;
        if !flag.load(Ordering::SeqCst) {
            call();
        }
    });
    Timer {
        cancelled,
        task: Some(task.abort_handle()),
    }
}

/// Turns the clock manual at `now` (ms since the epoch).
pub fn set_manual(now: u64) {
    let mut guard = manual();
    match guard.as_mut() {
        Some(clock) => clock.now = now,
        None => {
            *guard = Some(Manual {
                now,
                ..Manual::default()
            })
        }
    }
}

/// Back to the wall clock; every manual sleep ends now and every manual callback is dropped unrun.
pub fn set_real() {
    let dropped = manual().take();
    drop(dropped);
}

/// Moves a manual clock `ms` on, firing each timer due by then in order and letting what it woke run before the next.
pub async fn advance(ms: u64) {
    let Some(target) = manual().as_ref().map(|clock| clock.now.saturating_add(ms)) else {
        return;
    };
    loop {
        let fire = {
            let mut guard = manual();
            let Some(clock) = guard.as_mut() else {
                return;
            };
            match clock.timers.first_key_value() {
                Some((&(at, _), _)) if at <= target => {
                    let (_, fire) = clock.timers.pop_first().expect("a first timer");
                    clock.now = clock.now.max(at);
                    fire
                }
                _ => {
                    clock.now = clock.now.max(target);
                    return;
                }
            }
        };
        match fire {
            Fire::Wake(wake) => {
                let _ = wake.send(());
            }
            Fire::Call(call, cancelled) => {
                if !cancelled.load(Ordering::SeqCst) {
                    call();
                }
            }
        }
        settle().await;
    }
}

/// Lets the tasks a timer woke run until they wait again (a microtask flush, as `advanceTimersByTimeAsync` does).
async fn settle() {
    for _ in 0..16 {
        tokio::task::yield_now().await;
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ManualParams {
    now_ms: u64,
}

#[derive(Deserialize)]
struct AdvanceParams {
    ms: u64,
}

pub fn register(registry: &mut Registry) {
    registry.add("clock.manual", |call| Box::pin(manual_call(call)));
    registry.add("clock.advance", |call| Box::pin(advance_call(call)));
    handle!(registry, "clock.real", |_call| async {
        set_real();
        Reply::json(&())
    });
}

async fn manual_call(call: Call) -> Result<Reply, Fault> {
    let params: ManualParams = call.params()?;
    set_manual(params.now_ms);
    Reply::json(&())
}

async fn advance_call(call: Call) -> Result<Reply, Fault> {
    let params: AdvanceParams = call.params()?;
    advance(params.ms).await;
    Reply::json(&now_ms())
}

/// Rust tests that turn the process-wide clock manual, or run code on it, take this first.
#[cfg(any(test, feature = "test-support"))]
pub static TEST_CLOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// `new Date(ms).toISOString()` for a time since 1970.
pub fn iso(ms: u64) -> String {
    let (days, in_day) = (ms / 86_400_000, ms % 86_400_000);
    // Days to a civil date (Howard Hinnant's `civil_from_days`), for dates from 1970 on.
    let shifted = days + 719_468;
    let (era, day_of_era) = (shifted / 146_097, shifted % 146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        in_day / 3_600_000,
        in_day / 60_000 % 60,
        in_day / 1_000 % 60,
        in_day % 1_000
    )
}

/// Epoch ms of an ISO time (`YYYY-MM-DD[THH:MM[:SS[.mmm]]][Z|±HH:MM]`; no zone reads as UTC); None when it is none.
pub fn parse_iso(text: &str) -> Option<f64> {
    let text = text.trim().trim_end_matches('Z');
    let (date, time) = text.split_once('T').unwrap_or((text, "00:00:00"));
    // A zone after the time: `+09:00` is nine hours ahead of UTC.
    let (time, offset_ms) = match time.find(['+', '-']) {
        Some(at) => {
            let zone = &time[at + 1..];
            let (hours, minutes) = zone.split_once(':').unwrap_or((zone, "0"));
            let size =
                hours.parse::<f64>().ok()? * 3_600_000.0 + minutes.parse::<f64>().ok()? * 60_000.0;
            let ahead = time.as_bytes()[at] == b'+';
            (&time[..at], if ahead { size } else { -size })
        }
        None => (time, 0.0),
    };
    let mut parts = date.split('-');
    let year: i64 = parts.next()?.parse().ok()?;
    let month: i64 = parts.next()?.parse().ok()?;
    let day: i64 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let mut clock = time.split(':');
    let hours: f64 = clock.next()?.parse().ok()?;
    let minutes: f64 = clock.next().unwrap_or("0").parse().ok()?;
    let seconds: f64 = clock.next().unwrap_or("0").parse().ok()?;
    if clock.next().is_some() || hours >= 24.0 || minutes >= 60.0 || seconds >= 61.0 {
        return None;
    }
    // Howard Hinnant's `days_from_civil`.
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let year_of_era = y - era * 400;
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    Some(
        days as f64 * 86_400_000.0 + (hours * 3_600.0 + minutes * 60.0 + seconds) * 1_000.0
            - offset_ms,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_manual_sleep_ends_only_when_advanced_past_in_due_order() {
        let _serial = TEST_CLOCK.lock().await;
        set_manual(1_000);
        let order = std::sync::Arc::new(Mutex::new(Vec::new()));
        for (name, ms) in [("late", 300u64), ("early", 100)] {
            let order = std::sync::Arc::clone(&order);
            tokio::spawn(async move {
                sleep(Duration::from_millis(ms)).await;
                order.lock().unwrap().push((name, now_ms()));
            });
        }
        settle().await;
        advance(99).await;
        assert!(order.lock().unwrap().is_empty());
        advance(1).await;
        assert_eq!(*order.lock().unwrap(), vec![("early", 1_100)]);
        advance(500).await;
        assert_eq!(
            *order.lock().unwrap(),
            vec![("early", 1_100), ("late", 1_300)]
        );
        assert_eq!(now_ms(), 1_600);
        set_real();
    }

    #[tokio::test]
    async fn going_back_to_real_time_ends_every_manual_sleep() {
        let _serial = TEST_CLOCK.lock().await;
        set_manual(0);
        let slept = tokio::spawn(sleep(Duration::from_secs(3_600)));
        settle().await;
        set_real();
        tokio::time::timeout(Duration::from_secs(1), slept)
            .await
            .expect("ended")
            .expect("joined");
        assert!(now_ms() > 1_000_000_000_000);
    }
}
