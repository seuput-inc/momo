//! Fixed protocol ceilings. The shared counters charge producers before a result is retained.
use serde_json::Value;
use std::sync::atomic::{AtomicUsize, Ordering};

pub(super) const INPUT: usize = 32 * 1024;
pub(super) const STEPS: usize = 16;
pub(super) const WRITES: usize = 4;
pub(super) const READS: usize = 4;
pub(super) const DEPTH: usize = 8;
pub(super) const RETAIN: usize = 512 * 1024;
pub(in crate::agentctl::service) const OUTPUT: usize = 8 * 1024;
pub(super) const MAX_MS: u64 = 120_000;
pub(super) const DEFAULT_MS: u64 = 30_000;
const INTERMEDIATE: usize = 4 * 1024 * 1024;
const CALLS: usize = 24;
const OPERATIONS: usize = 10_000;
pub(super) type Checked<T> = Result<T, &'static str>;

#[derive(Default)]
pub(super) struct ExecutionBudget {
    calls: AtomicUsize,
    writes: AtomicUsize,
    ops: AtomicUsize,
    bytes: AtomicUsize,
}
fn charge(counter: &AtomicUsize, n: usize, max: usize, code: &'static str) -> Checked<()> {
    if counter.fetch_add(n, Ordering::Relaxed).saturating_add(n) > max {
        Err(code)
    } else {
        Ok(())
    }
}
impl ExecutionBudget {
    pub fn call(&self, write: bool) -> Checked<()> {
        charge(&self.calls, 1, CALLS, "max_calls")?;
        if write {
            charge(&self.writes, 1, WRITES, "max_writes")?;
        }
        Ok(())
    }
    pub fn ops(&self, n: usize) -> Checked<()> {
        charge(&self.ops, n, OPERATIONS, "max_operations")
    }
    pub fn bytes(&self, n: usize) -> Checked<()> {
        charge(&self.bytes, n, INTERMEDIATE, "max_data")
    }
}

// Count encoded bytes without making a second (possibly very large) JSON string.
pub(super) fn size(value: &Value) -> usize {
    #[derive(Default)]
    struct Counter(usize);
    impl std::io::Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 += bytes.len();
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut c = Counter::default();
    serde_json::to_writer(&mut c, value).expect("JSON value");
    c.0
}
