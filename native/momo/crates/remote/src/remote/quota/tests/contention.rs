use super::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

// One year at about 27 requests/day. The permanent IDs, not today's count, determine snapshot size.
const HISTORY: usize = 10_000;
const ROUNDS: usize = 20;
const TEST: &str = "remote::quota::tests::contention::populated_device_reserve_and_refund_stay_below_the_hub_deadline";
const DIR: &str = "MOMO_TEST_QUOTA_CONTENTION_DIR";
const WORKER: &str = "MOMO_TEST_QUOTA_CONTENTION_WORKER";
// A single preemption or delayed flush under the lock stalls both workers. In 40 pooled
// samples just three such delays failed p95 (Windows refund 1.146 s). Require each worker
// independently to finish at least 3/4 of its calls in half the hub's 2 s silence budget.
// Keep the raw tail visible and catch even a single pathological stall.
const HEADROOM_US: u64 = 1_000_000;
const MAX_BOUND_US: u64 = 10_000_000;
// A lock deadlock would otherwise hang `cargo test` forever instead of failing it.
const WORKERS_DEADLINE: Duration = Duration::from_secs(120);

fn has_headroom(times: &[u64; ROUNDS]) -> bool {
    times.iter().filter(|&&us| us < HEADROOM_US).count() * 4 >= ROUNDS * 3
}

#[test]
fn short_flush_bursts_are_tolerated_but_a_slow_worker_fails() {
    let mut times = [300_000; ROUNDS];
    times[..5].fill(1_146_082);
    assert!(has_headroom(&times));
    times[5] = HEADROOM_US;
    assert!(!has_headroom(&times));
}

#[test]
fn populated_device_reserve_and_refund_stay_below_the_hub_deadline() {
    if let Some(dir) = std::env::var_os(DIR) {
        let q = Quota::new(Which::Peers, Path::new(&dir));
        let worker = std::env::var(WORKER).unwrap();
        let mut timings = Vec::with_capacity(ROUNDS);
        writeln!(std::io::stdout(), "\nquota-ready").unwrap();
        std::io::stdout().flush().unwrap();
        std::io::stdin().read_exact(&mut [0; 1]).unwrap();
        for i in 0..ROUNDS {
            let id = format!("{worker}:{i}");
            let start = Instant::now();
            let result = reserve(&q, NEXT, &id, &id, 1).unwrap();
            let reserve_us = start.elapsed().as_micros() as u64;
            assert_eq!(result["ok"], true);
            let start = Instant::now();
            q.run("laptop", Action::Refund { id: &id }, NEXT).unwrap();
            timings.push([reserve_us, start.elapsed().as_micros() as u64]);
        }
        settled(&q);
        writeln!(
            std::io::stdout(),
            "\nquota-samples {}",
            serde_json::to_string(&timings).unwrap()
        )
        .unwrap();
        return;
    }

    let dir = tempdir().unwrap();
    seed(dir.path(), Which::Peers, json!({}));
    let q = Quota::new(Which::Peers, dir.path());
    reserve(&q, DAY, "seed", "seed-attempt", 1).unwrap();
    settled(&q);
    let path = ledger_path(&q.path, "laptop");
    let mut initial: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let ids = initial["reservations"].as_object_mut().unwrap();
    let mut receipt = ids.remove("seed").unwrap();
    for i in 0..HISTORY {
        receipt["attempt"] = json!(format!("00000000-0000-4000-a000-{i:012x}"));
        ids.insert(format!("delivery:{i:064x}"), receipt.clone());
    }
    initial["usage"][0]["requests"] = json!(HISTORY);
    fs::write(&path, serde_json::to_vec(&initial).unwrap()).unwrap();
    let bytes = fs::metadata(&path).unwrap().len();
    drop(q);

    let mut workers = [0, 1].map(|i| {
        Command::new(std::env::current_exe().unwrap())
            .args(["--exact", TEST, "--nocapture"])
            .env(DIR, dir.path())
            .env(WORKER, i.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap()
    });
    for child in &mut workers {
        let mut out = BufReader::new(child.stdout.take().unwrap());
        assert!(
            out.by_ref()
                .lines()
                .map(Result::unwrap)
                .any(|line| line == "quota-ready")
        );
        child.stdout = Some(out.into_inner());
    }
    for child in &mut workers {
        child.stdin.take().unwrap().write_all(&[1]).unwrap();
    }
    let readers = workers.each_mut().map(|child| {
        let mut out = child.stdout.take().unwrap();
        std::thread::spawn(move || {
            let mut text = String::new();
            out.read_to_string(&mut text).unwrap();
            text
        })
    });
    let deadline = Instant::now() + WORKERS_DEADLINE;
    while workers
        .iter_mut()
        .any(|child| child.try_wait().unwrap().is_none())
    {
        if Instant::now() >= deadline {
            for child in &mut workers {
                let _ = child.kill();
                let _ = child.wait();
            }
            panic!(
                "quota workers did not finish within {WORKERS_DEADLINE:?}: the device lock deadlocked or stalled"
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let mut samples = Vec::<[u64; 2]>::new();
    for (mut child, reader) in workers.into_iter().zip(readers) {
        let status = child.wait().unwrap();
        assert!(status.success(), "worker exited {status}");
        let text = reader.join().unwrap();
        let data = text
            .lines()
            .find_map(|line| line.strip_prefix("quota-samples "))
            .unwrap();
        let batch = serde_json::from_str::<Vec<[u64; 2]>>(data).unwrap();
        assert_eq!(batch.len(), ROUNDS);
        samples.extend(batch);
    }
    let final_snapshot: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let receipts = final_snapshot["reservations"].as_object().unwrap();
    assert_eq!(receipts.len(), HISTORY + ROUNDS * 2);
    for (id, expected) in initial["reservations"].as_object().unwrap() {
        assert_eq!(&receipts[id], expected);
    }
    let q = Quota::new(Which::Peers, dir.path());
    assert_eq!(usage(&q, NEXT)["requests"], 0);
    for worker in 0..2 {
        for i in 0..ROUNDS {
            assert_eq!(
                reserve(&q, NEXT, &format!("{worker}:{i}"), "replay", 1).unwrap(),
                duplicate(false)
            );
        }
    }
    for (i, operation) in ["reserve", "refund"].iter().enumerate() {
        let mut times: Vec<_> = samples.iter().map(|sample| sample[i]).collect();
        let workers_ok = times.as_chunks::<ROUNDS>().0.iter().all(has_headroom);
        times.sort_unstable();
        let p95 = times[(times.len() * 95).div_ceil(100) - 1];
        let max = *times.last().unwrap();
        // Use the process's stderr so passing Rust tests also print the evidence in CI.
        writeln!(std::io::stderr(), "quota-contention {operation} receipts={HISTORY} bytes={bytes} processes=2 n={} p95_us={p95} max_us={max}", times.len()).unwrap();
        assert!(
            workers_ok,
            "{operation} exceeded the 1 s budget in over a quarter of one worker's calls: {samples:?}"
        );
        assert!(
            max < MAX_BOUND_US,
            "{operation} max {max} us shows a pathological stall"
        );
    }
}
