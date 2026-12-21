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
