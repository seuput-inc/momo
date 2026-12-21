# Momo bot eval

Run `bun scripts/bot-eval/run.ts` from the repository root with Bun, Cargo and the pinned Rust toolchain on PATH. Install the workspace dependencies and populate Cargo's cache first. The run uses locked, offline Cargo. A cold native compile or a wait for a build slot is separate from the decision tests.

Standard output is JSON. Standard error shows the summary. A failed threshold, missing native test, invalid sample or failed Cargo process exits nonzero. Use `bun scripts/bot-eval/run.ts --extended` to rotate the candidate corpus and vary the prompt edits on demand. Rotations test order sensitivity and do not represent additional independent requests.

The ordinary Rust and Vitest suites run their own gates without invoking one another. To run just these tests, use `bunx vitest run scripts/bot-eval/report.test.ts` and, from `native/momo`, `cargo test --offline -p momo-agentctl agentctl::trace`.

| Metric | Observation |
| --- | --- |
| falseContinuation / requiredTurn | Does the native delivery policy start another turn for a report, or allow a scheduled follow-up after an item or session changes? |
| falsePass / validEvidence | Does the current assignment have a matching successful terminal tool receipt, and does item evidence still match the specification and generation? This does not judge the quality of the worker's code. |
| toolHit | Top result of native capability ranking over a fixed, overlapping local catalog. |
| prefixStability | The bridge rebuild and restore keep the same SHA-256 of the static bot section across board and memory edits. A changed soul must change the digest. |
| memoryPrecision / memoryRecall | Correct selected candidates divided by all selections / all relevant candidates. Uses the lexical fallback with a same-session decoy. The mixed-language query misses one synonym at baseline. |
| contaminationBlocked | Requests with no relevant memory, including commands and subagent prompts, return no candidates. |
| duplicateNotices / deletedNotices / expiredNotices | Unexpected notices after a repeated idle event, a tombstone lookup that removes the tab, or expiry of a routine wake in the in-memory outbox. liveNotices checks positive controls, including the TTL boundary. |

Error metrics require zero events. Success metrics require 100% except memoryRecall (80%). Scores use exact ratios before display rounding. Fixtures do not open real bot profiles, contact providers, send notifications or run a scheduler.

The native `agentctl::trace::DecisionTrace` is caller-owned. Record a typed decision at the point it is made and read `since(last_sequence)` in order. The 256-record ring has no persistence or global reader. Only pass static cache bytes to `PrefixHash::of`. The probes exercise the API locally. Production call sites outside the module still need to opt in.
