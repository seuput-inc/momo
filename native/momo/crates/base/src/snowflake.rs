//! Tab ids: stock pi-utils' `Snowflake.Source` (`snowflake.ts`), minted before omp starts. A 16-character lowercase hex
//! id, `(time - EPOCH) << 22 | sequence`, time-ordered and unique within the process. The core's pool mints a restored
//! tab's id here, and main's synchronous callers reach the same sequence through the hub's `snowflake` kind.

use std::sync::LazyLock;
use std::sync::atomic::{AtomicU32, Ordering};

use serde::Deserialize;
use serde_json::value::RawValue;

use crate::hub::{Kind, Outcome, params};

/// Stock's epoch (2015-01-01T00:00:00Z).
const EPOCH: i64 = 1_420_070_400_000;
const MAX_SEQ: u32 = 0x3f_ffff;
const MAX_DT: i64 = (1 << 42) - 1;

/// The process's sequence, seeded at random as stock seeds its source.
static SEQ: LazyLock<AtomicU32> = LazyLock::new(|| {
    let mut seed = [0u8; 4];
    // A failed read leaves zero: the ids stay unique within the process, only less spread across processes.
    let _ = crate::sys::random(&mut seed);
    AtomicU32::new(u32::from_ne_bytes(seed) & MAX_SEQ)
});

/// The next id at `Date.now()`.
pub fn next() -> String {
    next_at(i64::try_from(crate::clock::wall_ms()).unwrap_or(i64::MAX))
}

/// The next id at `timestamp` (ms since the Unix epoch). Saturated as stock's `formatParts`: a clock before the epoch
/// or past ~2154 still yields 16 hex characters.
pub fn next_at(timestamp: i64) -> String {
    let seq = SEQ.fetch_add(1, Ordering::Relaxed).wrapping_add(1) & MAX_SEQ;
    format_id(timestamp, seq)
}

fn format_id(timestamp: i64, seq: u32) -> String {
    let dt = timestamp.saturating_sub(EPOCH).clamp(0, MAX_DT) as u64;
    format!("{:016x}", (dt << 22) | u64::from(seq))
}

/// Main's `nextSnowflake()` (`src/main/snowflake.ts`): one instance serves every caller, `next` with an optional `at`.
pub const KIND: Kind = Kind {
    name: "snowflake",
    open: |_, _, _| Ok(()),
    call,
    close: |_| {},
};

#[derive(Deserialize)]
struct Next {
    at: Option<i64>,
}

fn call(_: u64, method: &str, raw: &RawValue) -> Outcome {
    match method {
        "next" => match params::<Next>(raw) {
            Ok(Next { at }) => Outcome::ok(&at.map_or_else(next, next_at)),
            Err(fault) => Outcome::Now(Err(fault)),
        },
        _ => Outcome::fault("no_method", method.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_is_the_time_since_the_epoch_above_the_sequence_in_sixteen_hex_digits() {
        assert_eq!(format_id(EPOCH, 0), "0000000000000000");
        assert_eq!(format_id(EPOCH + 1, 5), "0000000000400005");
        assert_eq!(format_id(1_800_000_000_000, 0x3f_ffff), "161d6468003fffff");
    }

    #[test]
    fn a_clock_before_the_epoch_or_past_the_field_saturates() {
        assert_eq!(format_id(0, 1), "0000000000000001");
        assert_eq!(format_id(EPOCH - 1, 1), "0000000000000001");
        assert_eq!(format_id(EPOCH + (1 << 42), 1), "ffffffffffc00001");
        assert_eq!(format_id(i64::MIN, 0).len(), 16);
        assert_eq!(format_id(i64::MAX, 0).len(), 16);
    }

    #[test]
    fn ids_minted_at_one_time_differ_and_order_by_sequence() {
        let first = next_at(EPOCH + 7);
        let second = next_at(EPOCH + 7);
        assert_ne!(first, second);
        let seq = |id: &str| u64::from_str_radix(id, 16).unwrap() & u64::from(MAX_SEQ);
        assert_eq!((seq(&first) + 1) & u64::from(MAX_SEQ), seq(&second));
        assert_eq!(next().len(), 16);
    }
}
