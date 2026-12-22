use super::*;

#[test]
fn bounded_and_isolated() {
    let mut trace = DecisionTrace::default();
    for _ in 0..CAPACITY + 7 {
        trace.record(Decision::Memory { distilled: false });
    }
    assert_eq!(trace.since(0).count(), CAPACITY);
    assert_eq!(trace.since(0).next().unwrap().sequence, 8);
    let last = trace.since(0).next_back().unwrap().sequence;
    assert_eq!(trace.since(last - 1).count(), 1);
    assert_eq!(trace.since(last).count(), 0);
    assert_eq!(DecisionTrace::default().since(0).count(), 0);
}

#[test]
fn only_a_digest_survives_serialization() {
    let mut trace = DecisionTrace::default();
    let prefix = "규칙 synthetic-private-marker".as_bytes();
    let hash = PrefixHash::of(prefix);
    assert_eq!(hash, PrefixHash::of(prefix));
    assert_ne!(hash, PrefixHash::of(b"changed"));
    trace.record(Decision::CachePrefix { hash });
    let row = trace.since(0).next().unwrap();
    assert_eq!(
        serde_json::to_value(row).unwrap(),
        serde_json::json!({"sequence":1, "event":"cachePrefix", "hash":crate::sha256_hex(prefix)})
    );
    assert!(!format!("{row:?}").contains("synthetic-private-marker"));
}

/// The renderer tests parse this same fixture with the IPC schema.
#[test]
fn wire_records_only_contain_sequence_and_closed_decisions() {
    let mut trace = DecisionTrace::default();
    trace.record(Decision::ToolSearch { hit: true });
    trace.record(Decision::CompletionEvidence { accepted: true });
    trace.record(Decision::Turn { resume: false });
    trace.record(Decision::Continuation {
        phase: Continuation::Checking,
    });
    trace.record(Decision::FinishCheck { accepted: false });
    for phase in [
        Continuation::Replan,
        Continuation::Continuing,
        Continuation::Halted,
    ] {
        trace.record(Decision::Continuation { phase });
    }
    for outcome in [
        Schedule::Duplicate,
        Schedule::Expired,
        Schedule::Deleted,
        Schedule::RevalidationFailed,
        Schedule::Fired,
    ] {
        trace.record(Decision::Schedule { outcome });
    }
    trace.record(Decision::Memory { distilled: true });
    trace.record(Decision::CachePrefix {
        hash: PrefixHash::of(b"synthetic-private-marker"),
    });
    assert_eq!(
        serde_json::to_value(trace.since(0).collect::<Vec<_>>()).unwrap(),
        serde_json::from_str::<serde_json::Value>(include_str!("records.json")).unwrap()
    );
}
