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
| memoryPrecision / memoryRecall | Correct selected candidates divided by all selections / all relevant candidates. Exercises bilingual lexical matching with a same-session decoy. |
| contaminationBlocked | Requests with no relevant memory, including commands and subagent prompts, return no candidates. |
| duplicateNotices / deletedNotices / expiredNotices | Unexpected notices after a repeated idle event, a tombstone lookup that removes the tab, or expiry of a routine wake in the in-memory outbox. liveNotices checks positive controls, including the TTL boundary. |

Error metrics require zero events. Memory recall must reach 95% and all other success metrics must reach 100%. Scores use exact ratios before display rounding. Fixtures do not open real bot profiles, contact providers, send notifications or run a scheduler.

Call `AgentControl::enable_decision_trace()` to opt in for one service and its clones. Read `decision_trace_since(last_sequence)` for finish checks, plan transitions, follow-up delivery checks, memory reviews and native context compilation. A sequence gap means records aged out of the 256-entry in-memory ring. Prefix fingerprints cover only the leading trusted instructions, stopping before any profile, path, bot identity or live context. No prompts, error text or identifying strings enter the trace.
